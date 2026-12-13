use super::*;

fn map_drawing(row: crate::db::PgRow) -> DrawingRow {
    DrawingRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        number: row.get("number"),
        revision: row.get("revision"),
        title: row.get("title"),
        discipline: row.get("discipline"),
        status: row.get("status"),
        issue_date: row.get("issue_date"),
        received_date: row.get("received_date"),
        supersedes_id: row.get("supersedes_id"),
        file_rel: row.get("file_rel"),
        file_blob_sha256: row.get("file_blob_sha256"),
        file_bytes: row.get("file_bytes"),
        notes: row.get("notes"),
        extra_json: row.get("extra_json"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

/// One drawing row, WITHOUT an org filter — the read .NET's `FindById` makes,
/// which is why the id-addressed writes resolve the project (and its org)
/// before the fence.
pub async fn find_drawing(pool: &PgPool, id: i64) -> ApiResult<Option<DrawingRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {DRAWING_COLUMNS} FROM drawing
         WHERE id = $1 AND deleted_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(map_drawing))
}

pub fn to_drawing_dto(row: &DrawingRow) -> DrawingDto {
    DrawingDto {
        id: row.id,
        number: row.number.clone(),
        revision: row.revision.clone(),
        title: row.title.clone(),
        discipline: row.discipline.clone(),
        status: row.status.clone(),
        issue_date: row.issue_date,
        received_date: row.received_date,
        supersedes_id: row.supersedes_id,
        file_rel: row.file_rel.clone(),
        file_blob_sha256: row.file_blob_sha256.clone(),
        file_bytes: row.file_bytes,
        notes: row.notes.clone(),
        extra: row.extra_json.clone(),
        version: row.version,
    }
}

/// A revision may only supersede a revision of the SAME project — a chain that
/// crosses a register is a chain nobody can walk — and may not close a cycle
/// in it. The walk is bounded at 32 hops: a cycle hits the bound long before a
/// real chain would.
async fn supersedes_errors(
    pool: &PgPool,
    project_id: i64,
    target_id: i64,
    self_id: i64,
) -> ApiResult<BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let Some(target) = find_drawing(pool, target_id).await? else {
        errors.insert(
            "supersedesId".into(),
            "The drawing superseded must be on the same project.".into(),
        );
        return Ok(errors);
    };
    if target.project_id != project_id {
        errors.insert(
            "supersedesId".into(),
            "The drawing superseded must be on the same project.".into(),
        );
        return Ok(errors);
    }

    // One recursive read, not one point lookup per hop: a ten-revision chain
    // used to pay eleven round trips before the write transaction even opened.
    // The depth bound keeps a corrupt (cyclic) chain from looping forever; the
    // returned rows are then checked for a repeat, which is exactly the loop
    // the old walk detected.
    let chain = crate::db::query(
        "WITH RECURSIVE chain AS (
             SELECT d.id, d.supersedes_id, 1 AS depth
             FROM drawing d
             WHERE d.id = $2 AND d.deleted_at IS NULL
             UNION ALL
             SELECT d.id, d.supersedes_id, c.depth + 1
             FROM drawing d
             JOIN chain c ON d.id = c.supersedes_id
             WHERE d.deleted_at IS NULL AND c.depth < 64
         )
         SELECT id, supersedes_id, depth FROM chain ORDER BY depth",
    )
    .bind(self_id)
    .bind(target_id)
    .fetch_all(pool)
    .await?;
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(self_id);
    for row in &chain {
        if !seen.insert(row.get::<i64, _>("id")) {
            errors.insert(
                "supersedesId".into(),
                "That supersedes chain would close into a loop.".into(),
            );
            return Ok(errors);
        }
    }
    // The bound was reached while the last row still named a parent: the chain
    // is longer than this register accepts (or is corrupt). Reject it rather
    // than silently accepting a loop that sits just past the bound.
    let truncated = chain.len() >= 64
        && chain
            .last()
            .is_some_and(|row| row.get::<Option<i64>, _>("supersedes_id").is_some());
    if truncated {
        errors.insert(
            "supersedesId".into(),
            "That supersedes chain is too long or closes into a loop.".into(),
        );
        return Ok(errors);
    }
    Ok(errors)
}

pub(crate) fn drawing_unique_error(constraint: &str) -> ApiError {
    let field = "number";
    let message = format!("A row with the same unique key already exists ({constraint}).");
    unique_violation(field, message)
}

pub(crate) fn drawing_write_error(error: DbError) -> ApiError {
    if let Some(constraint) = constraint_of(&error)
        && constraint == "idx_drawing_number_rev"
    {
        return drawing_unique_error(constraint);
    }
    ApiError::from(error)
}

/// Add a drawing to the register. A duplicated number+revision is 422.
pub async fn create_drawing(
    pool: &PgPool,
    code: &str,
    request: &CreateDrawingRequest,
    user: &CurrentUser,
) -> ApiResult<(String, DrawingDto)> {
    // The fence, in the .NET order: the project the URL names (org-scoped
    // 404), then membership (403), then the finer permission (403).
    let project = find_project_by_code(pool, code, user.org_id).await?;
    user.ensure_can_access(&project.code)?;
    ensure_register_permission(pool, user, &project.code, permissions::DRAWING_EDIT).await?;

    let status = request
        .status
        .as_deref()
        .unwrap_or(wms_core::registers::DRAWING_STATUS_CURRENT)
        .trim();

    let mut errors = wms_core::registers::drawing_validate(wms_core::registers::DrawingFields {
        number: request.number.as_deref(),
        revision: request.revision.as_deref(),
        title: request.title.as_deref(),
        discipline: request.discipline.as_deref(),
        status: Some(status),
        notes: request.notes.as_deref(),
        supersedes_id: request.supersedes_id,
        self_id: 0,
    });
    for (key, message) in wms_core::registers::validate_extra(
        project.field_sets.as_ref(),
        "Drawing",
        request.extra.as_ref(),
    ) {
        errors.entry(key).or_insert(message);
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    if let Some(target) = request.supersedes_id {
        let supersedes = supersedes_errors(pool, project.id, target, 0).await?;
        if !supersedes.is_empty() {
            return Err(ApiError::validation(supersedes));
        }
    }

    let number = request
        .number
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let revision = request
        .revision
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let status = status.to_string();
    let extra_json = extra_value(request.extra.as_ref());

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH inserted AS (
             INSERT INTO drawing (project_id, number, revision, title, discipline, status,
                                  issue_date, received_date, supersedes_id,
                                  file_rel, file_blob_sha256, file_bytes, notes, extra_json,
                                  created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $15)
             RETURNING to_jsonb(drawing)::text AS doc, drawing.id, drawing.project_id
         )
         SELECT i.id, i.doc, (SELECT org_id FROM project p WHERE p.id = i.project_id) AS org_id
         FROM inserted i",
    )
    .bind(project.id)
    .bind(&number)
    .bind(&revision)
    .bind(clean(&request.title))
    .bind(clean(&request.discipline))
    .bind(&status)
    .bind(request.issue_date)
    .bind(request.received_date)
    .bind(request.supersedes_id)
    .bind(clean(&request.file_rel))
    .bind(clean(&request.file_blob_sha256))
    .bind(request.file_bytes)
    .bind(clean(&request.notes))
    .bind(extra_json)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(drawing_write_error)?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    let org_id: i64 = row.get("org_id");
    record_audit(
        &mut tx,
        org_id,
        "drawing",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let created = find_drawing(pool, id).await?.ok_or_else(|| {
        ApiError::new_internal("The drawing vanished right after it was written.")
    })?;
    Ok((new_operation_id(), to_drawing_dto(&created)))
}

/// Change a drawing. A stale version is the 409; the supersedes chain is
/// re-checked only when the request CHANGES the target.
pub async fn update_drawing(
    pool: &PgPool,
    id: i64,
    request: &UpdateDrawingRequest,
    user: &CurrentUser,
) -> ApiResult<(String, DrawingDto)> {
    let current = find_drawing(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such drawing."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    user.ensure_can_access(&project.code)?;
    ensure_register_permission(pool, user, &project.code, permissions::DRAWING_EDIT).await?;

    let number = merged(request.number.as_deref(), Some(&current.number))
        .unwrap_or_default()
        .trim()
        .to_string();
    let revision = merged(request.revision.as_deref(), Some(&current.revision))
        .unwrap_or_default()
        .trim()
        .to_string();
    let status = merged(request.status.as_deref(), Some(&current.status))
        .unwrap_or_default()
        .trim()
        .to_string();

    let mut errors = wms_core::registers::drawing_validate(wms_core::registers::DrawingFields {
        number: Some(&number),
        revision: Some(&revision),
        title: request.title.as_deref().or(current.title.as_deref()),
        discipline: request
            .discipline
            .as_deref()
            .or(current.discipline.as_deref()),
        status: Some(&status),
        notes: request.notes.as_deref().or(current.notes.as_deref()),
        supersedes_id: request.supersedes_id.unwrap_or(current.supersedes_id),
        self_id: id,
    });
    if request.extra.is_some() {
        for (key, message) in wms_core::registers::validate_extra(
            project.field_sets.as_ref(),
            "Drawing",
            request.extra.as_ref(),
        ) {
            errors.entry(key).or_insert(message);
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let supersedes_id = request.supersedes_id.unwrap_or(current.supersedes_id);
    if let Some(Some(changed)) = request.supersedes_id
        && Some(changed) != current.supersedes_id
    {
        let supersedes = supersedes_errors(pool, current.project_id, changed, id).await?;
        if !supersedes.is_empty() {
            return Err(ApiError::validation(supersedes));
        }
    }

    let title = merged(request.title.as_deref(), current.title.as_deref());
    let discipline = merged(request.discipline.as_deref(), current.discipline.as_deref());
    let notes = merged(request.notes.as_deref(), current.notes.as_deref());
    let file_rel = merged(request.file_rel.as_deref(), current.file_rel.as_deref());
    let file_blob_sha256 = merged(
        request.file_blob_sha256.as_deref(),
        current.file_blob_sha256.as_deref(),
    );
    let file_bytes = request.file_bytes.or(current.file_bytes);
    let issue_date = request.issue_date.unwrap_or(current.issue_date);
    let received_date = request.received_date.unwrap_or(current.received_date);
    let extra_json = match request.extra.as_ref() {
        None => current.extra_json.clone(),
        Some(extra) => extra_value(Some(extra)),
    };

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM drawing t WHERE t.id = $1
         )
         UPDATE drawing AS t
         SET number = $2, revision = $3, title = $4, discipline = $5, status = $6,
             issue_date = $7, received_date = $8, supersedes_id = $9,
             file_rel = $10, file_blob_sha256 = $11, file_bytes = $12, notes = $13,
             extra_json = $14,
             updated_at = now(), updated_by = $15,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND version = $16
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS org_id",
    )
    .bind(id)
    .bind(&number)
    .bind(&revision)
    .bind(&title)
    .bind(&discipline)
    .bind(&status)
    .bind(issue_date)
    .bind(received_date)
    .bind(supersedes_id)
    .bind(&file_rel)
    .bind(&file_blob_sha256)
    .bind(file_bytes)
    .bind(&notes)
    .bind(extra_json)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(drawing_write_error)?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(drawing_version_conflict(pool, id, request.version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let org_id: i64 = row.get("org_id");
    record_audit(
        &mut tx,
        org_id,
        "drawing",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_drawing(pool, id).await?.ok_or_else(|| {
        ApiError::new_internal("The drawing vanished right after it was written.")
    })?;
    Ok((new_operation_id(), to_drawing_dto(&after)))
}

/// Remove a drawing from the register. A stale version is the 409.
pub async fn delete_drawing(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    let current = find_drawing(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such drawing."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    user.ensure_can_access(&project.code)?;
    ensure_register_permission(pool, user, &project.code, permissions::DRAWING_EDIT).await?;

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM drawing t WHERE t.id = $1
         )
         UPDATE drawing AS t
         SET deleted_at = now(), deleted_by = $2,
             updated_at = now(), updated_by = $2,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND version = $3
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS org_id",
    )
    .bind(id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(drawing_version_conflict(pool, id, version, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let org_id: i64 = row.get("org_id");
    record_audit(
        &mut tx,
        org_id,
        "drawing",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn drawing_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    current: &DrawingRow,
) -> ApiResult<ApiError> {
    let fresh = find_drawing(pool, id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This drawing was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "drawing".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_drawing_dto(&fresh)).expect("a DTO serializes")),
        },
    ))
}
