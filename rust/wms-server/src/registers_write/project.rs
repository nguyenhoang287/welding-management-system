use super::*;

fn map_project(row: crate::db::PgRow) -> ProjectRow {
    ProjectRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
        code: row.get("code"),
        name: row.get("name"),
        client: row.get("client"),
        location: row.get("location"),
        site: row.get("site"),
        timezone: row.get("timezone"),
        id_prefix: row.get("id_prefix"),
        id_width: row.get("id_width"),
        cert_no_prefix: row.get("cert_no_prefix"),
        cert_no_width: row.get("cert_no_width"),
        updated_at: row.get("updated_at"),
        updated_by: row.get("updated_by"),
        version: row.get("version"),
    }
}

pub async fn find_project_row_by_code(
    pool: &PgPool,
    code: &str,
    org_id: i64,
) -> ApiResult<Option<ProjectRow>> {
    let trimmed = code.trim();
    Ok(crate::db::query(&format!(
        "SELECT {PROJECT_COLUMNS} FROM project
         WHERE code = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(trimmed)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_project))
}

pub(crate) fn to_summary(row: &ProjectRow) -> ProjectSummary {
    ProjectSummary {
        id: row.id,
        code: row.code.clone(),
        name: row.name.clone(),
        client: row.client.clone(),
        location: row.location.clone(),
        site: row.site.clone(),
        timezone: row.timezone.clone(),
        id_prefix: row.id_prefix.clone(),
        id_width: row.id_width,
        cert_no_prefix: row.cert_no_prefix.clone(),
        cert_no_width: row.cert_no_width,
        version: row.version,
    }
}

pub(crate) fn project_unique_error(constraint: &str) -> ApiError {
    let field = "code";
    let message = format!("A row with the same unique key already exists ({constraint}).");
    unique_violation(field, message)
}

pub(crate) fn project_write_error(error: DbError) -> ApiError {
    if let Some(constraint) = constraint_of(&error)
        && constraint == "idx_project_code"
    {
        return project_unique_error(constraint);
    }
    ApiError::from(error)
}

/// Create a project. Admin only — a project is the container every other row
/// points into, and a container built casually is a container somebody has to
/// dismantle with real data inside it. The creator becomes the project's
/// manager, so the person who built it never has to ask somebody else for the
/// row that lets them see it.
///
/// <para>NO audit row is written: the .NET `ProjectRepository.Insert` records
/// none, and the audit read endpoint serves this same table.</para>
pub async fn create_project(
    pool: &PgPool,
    request: &CreateProjectRequest,
    user: &CurrentUser,
) -> ApiResult<(String, ProjectSummary)> {
    ensure_project_admin(user)?;

    let mut errors = wms_core::registers::project_validate_code(request.code.as_deref());
    for (key, message) in
        wms_core::registers::project_validate_widths(request.id_width, request.cert_no_width)
    {
        errors.entry(key).or_insert(message);
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let code = request
        .code
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut tx = pool.begin().await?;
    let id: i64 = crate::db::query(
        "INSERT INTO project (org_id, code, name, client, location, site,
                              id_prefix, id_width, cert_no_prefix, cert_no_width,
                              created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
         RETURNING id",
    )
    .bind(user.org_id)
    .bind(&code)
    .bind(request.name.as_deref().unwrap_or_default().trim())
    .bind(request.client.as_deref().unwrap_or_default().trim())
    .bind(request.location.as_deref().unwrap_or_default().trim())
    .bind(request.site.as_deref().unwrap_or_default().trim())
    .bind(request.id_prefix.as_deref().unwrap_or_default().trim())
    .bind(request.id_width.unwrap_or(4))
    .bind(request.cert_no_prefix.as_deref().unwrap_or_default().trim())
    .bind(request.cert_no_width.unwrap_or(4))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(project_write_error)?
    .get(0);

    // The creator becomes the project's manager. The role is looked up by its
    // STABLE key, never by display name; a missing seed role skips the grant
    // rather than failing the write, exactly as .NET's null check does.
    if let Some(role_id) =
        crate::db::query_scalar::<_, i64>("SELECT id FROM app_role WHERE key = 'project-manager'")
            .fetch_optional(&mut *tx)
            .await?
    {
        crate::db::query(
            "INSERT INTO project_member (org_id, user_id, project_id, role_id, created_by)
             VALUES ($1, $2, $3, $4, $2)
             ON CONFLICT (user_id, project_id) DO NOTHING",
        )
        .bind(user.org_id)
        .bind(user.id)
        .bind(id)
        .bind(role_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    let created = find_project_row_by_code(pool, &code, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The project vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_summary(&created)))
}

/// Change a project. The code is deliberately absent from the body: it is the
/// thing every other table points at, and renaming it would be a migration
/// wearing a PATCH. Since project roles, the fine gate is `project.edit` at
/// THAT project — the Admin bypass lives inside the permission rule.
///
/// <para>NO audit row is written: the .NET `ProjectRepository.Update` records
/// none, and the audit read endpoint serves this same table.</para>
pub async fn update_project(
    pool: &PgPool,
    code: &str,
    request: &UpdateProjectRequest,
    user: &CurrentUser,
) -> ApiResult<(String, ProjectSummary)> {
    let current = find_project_row_by_code(pool, code, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("No such project '{}'.", code.trim())))?;
    user.ensure_can_access(&current.code)?;
    ensure_register_permission(pool, user, &current.code, permissions::PROJECT_EDIT).await?;

    let width_errors =
        wms_core::registers::project_validate_widths(request.id_width, request.cert_no_width);
    if !width_errors.is_empty() {
        return Err(ApiError::validation(width_errors));
    }

    let mut tx = pool.begin().await?;
    let affected = crate::db::query(
        "UPDATE project
         SET name = $3, client = $4, location = $5, site = $6,
             id_prefix = $7, id_width = $8, cert_no_prefix = $9, cert_no_width = $10,
             updated_at = now(), updated_by = $11,
             version = version + 1
         WHERE id = $1 AND version = $2",
    )
    .bind(current.id)
    .bind(request.version)
    .bind(
        merged(request.name.as_deref(), Some(&current.name))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.client.as_deref(), Some(&current.client))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.location.as_deref(), Some(&current.location))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.site.as_deref(), Some(&current.site))
            .unwrap_or_default()
            .trim(),
    )
    .bind(
        merged(request.id_prefix.as_deref(), Some(&current.id_prefix))
            .unwrap_or_default()
            .trim(),
    )
    .bind(request.id_width.unwrap_or(current.id_width))
    .bind(
        merged(
            request.cert_no_prefix.as_deref(),
            Some(&current.cert_no_prefix),
        )
        .unwrap_or_default()
        .trim(),
    )
    .bind(request.cert_no_width.unwrap_or(current.cert_no_width))
    .bind(user.id)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    if affected == 0 {
        tx.rollback().await.ok();
        return Err(project_version_conflict(
            pool,
            &current.code,
            user.org_id,
            request.version,
            &current,
        )
        .await?);
    }
    tx.commit().await?;

    let after = find_project_row_by_code(pool, &current.code, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The project vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_summary(&after)))
}

async fn project_version_conflict(
    pool: &PgPool,
    code: &str,
    org_id: i64,
    expected_version: i32,
    current: &ProjectRow,
) -> ApiResult<ApiError> {
    let fresh = find_project_row_by_code(pool, code, org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This project was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "project".into(),
            id: fresh.id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_summary(&fresh)).expect("a DTO serializes")),
        },
    ))
}
