use super::*;

fn map_welder(row: crate::db::PgRow) -> WelderRow {
    WelderRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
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

/// One live welder of the CALLER's organisation, or none. A deleted row is
/// none, and a row of another org is also none — both are 404s on the wire.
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
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

/// The validation .NET runs before a welder row is written — the port of the
/// field checks of `PeopleService.CreateWelder`/`UpdateWelder`. Returns the
/// field errors and the ADVISORY warnings the CCCD rule produced.
pub(crate) fn welder_validation(
    name: Option<&str>,
    dob: Option<chrono::NaiveDate>,
    id_number: Option<&str>,
    status: Option<&str>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut errors = BTreeMap::new();
    let mut warnings = Vec::new();

    let name = name.unwrap_or_default().trim();
    if name.is_empty() {
        errors.insert("name".into(), "Name is required.".into());
    }

    if let Some(day) = dob
        && day > wms_core::registers::today_local()
    {
        // A welder born in the future is a typo, and a typo in a date of
        // birth quietly corrupts the personnel report.
        errors.insert(
            "dob".into(),
            "The date of birth cannot be in the future.".into(),
        );
    }

    if !wms_core::registers::is_known_welder_status(status) {
        errors.insert(
            "status".into(),
            "Status must be Active, Inactive or Blacklist.".into(),
        );
    }

    // The ID number is ADVISORY: only a number that LOOKS like a 12-digit CCCD
    // and then disagrees with itself is worth a warning; a passport or an
    // old CMND is another kind of document, and warning about it would teach
    // people to ignore the warnings.
    let dob_text = dob.map(|day| day.format("%Y-%m-%d").to_string());
    let check = wms_core::registers::cccd_inspect(id_number, dob_text.as_deref());
    for conflict in &check.conflicts {
        warnings.push(format!("ID number: {conflict}"));
    }

    (errors, warnings)
}

pub(crate) fn welder_unique_error(_constraint: &str) -> ApiError {
    // The identity number is the roster's only unique key; both index names
    // migration 0021 may leave behind map to the same client field.
    let field = "idNumber";
    let message = "This identity number already exists in the roster.".to_string();
    unique_violation(field, message)
}

/// Add a welder. The name is canonicalised before it is stored, so
/// "Nguyễn Văn A" and "nguyễn văn a" are one person and not two.
pub async fn create_welder(
    pool: &PgPool,
    request: &CreateWelderRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WelderDto, Vec<String>)> {
    ensure_manage_people(user)?;

    let status = Some(
        request
            .status
            .as_deref()
            .unwrap_or(wms_core::registers::WELDER_STATUS_DEFAULT)
            .trim(),
    );
    let (errors, warnings) = welder_validation(
        request.name.as_deref(),
        request.dob,
        clean(&request.id_number),
        status,
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let name =
        wms_core::registers::normalize_welder_name(request.name.as_deref().unwrap_or_default());

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO welder (org_id, name, dob, id_number, phone, notes, status, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)
         RETURNING id, to_jsonb(welder)::text AS doc",
    )
    .bind(user.org_id)
    .bind(&name)
    .bind(request.dob)
    .bind(clean(&request.id_number))
    .bind(clean(&request.phone))
    .bind(clean(&request.notes))
    // Validation passed, so the status the rule saw is a known one.
    .bind(status)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        if let Some(constraint) = constraint_of(&error)
            && (constraint == "uq_welder_org_id_number" || constraint == "idx_welder_idnumber") {
                return welder_unique_error(constraint);
            }
        ApiError::from(error)
    })?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let created = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The welder vanished right after it was written."))?;
    Ok((new_operation_id(), to_welder_dto(&created), warnings))
}

/// Change a welder. `Ok` carries the row after the write; a stale version is
/// the 409 with the server's current row in FULL.
pub async fn update_welder(
    pool: &PgPool,
    id: i64,
    request: &UpdateWelderRequest,
    user: &CurrentUser,
) -> ApiResult<(String, WelderDto, Vec<String>)> {
    ensure_manage_people(user)?;
    let current = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))?;

    // Absent fields stay as they are; present ones are cleaned before the row
    // takes them. The rule reads the MERGED row — an update may not be able to
    // write a state the create path would refuse.
    let name = merged(request.name.as_deref(), Some(&current.name));
    let status = merged(request.status.as_deref(), Some(&current.status));
    let dob = request.dob.or(current.dob);
    let (errors, warnings) = welder_validation(
        name.as_deref(),
        dob,
        Some(
            request
                .id_number
                .as_deref()
                .map(str::trim)
                .unwrap_or(current.id_number.as_deref().unwrap_or_default()),
        ),
        status.as_deref(),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let name = wms_core::registers::normalize_welder_name(&name.unwrap_or_default());
    let id_number = merged(request.id_number.as_deref(), current.id_number.as_deref());
    let phone = merged(request.phone.as_deref(), current.phone.as_deref());
    let notes = merged(request.notes.as_deref(), current.notes.as_deref());
    let status = status.unwrap_or_default();

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM welder t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE welder AS t
         SET name = $3, dob = $4, id_number = $5, phone = $6, notes = $7, status = $8,
             updated_at = now(), updated_by = $9,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $10
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(&name)
    .bind(dob)
    .bind(&id_number)
    .bind(&phone)
    .bind(&notes)
    .bind(&status)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| {
        if let Some(constraint) = constraint_of(&error)
            && (constraint == "uq_welder_org_id_number" || constraint == "idx_welder_idnumber")
        {
            return welder_unique_error(constraint);
        }
        ApiError::from(error)
    })?;

    let Some(row) = row else {
        // A stale version changed nothing — no audit row for a refused write.
        tx.rollback().await.ok();
        return Err(
            welder_version_conflict(pool, id, request.version, user.org_id, &current).await?,
        );
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The welder vanished right after it was written."))?;
    Ok((new_operation_id(), to_welder_dto(&after), warnings))
}

/// Take a welder out of the roster without erasing them. A welder who has
/// welds cannot be deleted — the welds are the record of what was built and
/// by whom; Inactive or Blacklist says the same thing without losing history.
pub async fn delete_welder(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    ensure_manage_people(user)?;
    let current = find_welder(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such welder."))?;

    // weld_event does NOT carry a welder: a weld belongs to an assignment, and
    // the assignment names the welder. A weld is an EVENT — appended and never
    // deleted, so there is no soft-delete filter here.
    let welds: i64 = crate::db::query_scalar(
        "SELECT COUNT(*) FROM weld_event we JOIN assignment a ON a.id = we.assignment_id
         WHERE a.welder_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if welds > 0 {
        return Err(ApiError::rejected_by_rule(format!(
            "This welder has {welds} weld record(s) and cannot be deleted. \
             Set the status to Inactive or Blacklist instead."
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM welder t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE welder AS t
         SET deleted_at = now(), deleted_by = $3, updated_at = now(), updated_by = $3,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $4
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(user.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(welder_version_conflict(pool, id, version, user.org_id, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "welder",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The 409 the client can act on, in the shape `ConflictFactory.Create`
/// builds: the server's current row in FULL and the name of whoever moved it.
async fn welder_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    org_id: i64,
    current: &WelderRow,
) -> ApiResult<ApiError> {
    // A re-read first: the row that beat the caller may have moved further on.
    let fresh = find_welder(pool, id, org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This welder was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "welder".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(serde_json::to_value(to_welder_dto(&fresh)).expect("a DTO serializes")),
        },
    ))
}
