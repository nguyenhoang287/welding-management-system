use super::*;

fn map_certificate(row: crate::db::PgRow) -> CertificateRow {
    CertificateRow {
        id: row.get("id"),
        org_id: row.get("org_id"),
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

pub async fn find_certificate(
    pool: &PgPool,
    id: i64,
    org_id: i64,
) -> ApiResult<Option<CertificateRow>> {
    Ok(crate::db::query(&format!(
        "SELECT {CERT_COLUMNS} FROM certificate
         WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL"
    ))
    .bind(id)
    .bind(org_id)
    .fetch_optional(pool)
    .await?
    .map(map_certificate))
}

pub fn to_certificate_dto(row: &CertificateRow) -> CertificateDto {
    let status = wms_core::registers::cert_computed_status(
        row.valid_until,
        row.superseded_by,
        wms_core::registers::today_local(),
    );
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
        status: status.to_string(),
        created_at: crate::routes::dotnet_utc_json(row.created_at),
        created_by: row.created_by,
        updated_at: crate::routes::dotnet_utc_json(row.updated_at),
        updated_by: row.updated_by,
        version: row.version,
    }
}

/// The .NET contract binds `DateOnly DateOfTest` non-nullable; a client that
/// sends `0001-01-01` binds the struct default and the rule refuses it — the
/// same day shape this port refuses.
pub(crate) fn date_is_default(date: chrono::NaiveDate) -> bool {
    date == chrono::NaiveDate::from_ymd_opt(1, 1, 1).expect("year 1 is a date")
}

pub(crate) fn resolve_valid_until(
    request: &CreateCertificateRequest,
    date_of_test: chrono::NaiveDate,
    origin: &str,
) -> (
    Option<chrono::NaiveDate>,
    Vec<String>,
    BTreeMap<String, String>,
) {
    use wms_core::registers::{CERT_VALIDITY_DAYS, ORIGIN_PRE_QUALIFIED, cert_policy_valid_until};

    let mut errors = BTreeMap::new();
    let mut warnings = Vec::new();
    let earned_here = origin != ORIGIN_PRE_QUALIFIED;

    if date_is_default(date_of_test) {
        errors.insert(
            "dateOfTest".into(),
            "Date of test must be a valid date in YYYY-MM-DD format.".into(),
        );
        return (None, warnings, errors);
    }

    let expected = cert_policy_valid_until(date_of_test);
    let Some(given) = request.valid_until else {
        if !earned_here {
            // There is no default for a certificate earned elsewhere: the
            // 180-day policy is this system's rule, and it does not reach
            // somebody else's qualification.
            errors.insert(
                "validUntil".into(),
                "Valid until must be a valid date in YYYY-MM-DD format.".into(),
            );
            return (None, warnings, errors);
        }
        warnings.push(format!(
            "Valid Until was set to the policy value: date of test + {CERT_VALIDITY_DAYS} days ({}).",
            expected.format("%Y-%m-%d")
        ));
        return (Some(expected), warnings, errors);
    };

    // Checked BEFORE the policy: a date before the test is wrong whichever way
    // you look at it.
    if given < date_of_test {
        errors.insert(
            "validUntil".into(),
            "Valid until must be on or after the date of test.".into(),
        );
        return (None, warnings, errors);
    }
    if earned_here && given != expected {
        errors.insert(
            "validUntil".into(),
            format!(
                "Valid until must be {CERT_VALIDITY_DAYS} days after the date of test ({}).",
                expected.format("%Y-%m-%d")
            ),
        );
        return (None, warnings, errors);
    }
    (Some(given), warnings, errors)
}

/// The date printed on the certificate, when nobody said — the port of
/// `PeopleService.ResolveExpiryDate`. The issuing body's own validity is a
/// SUGGESTION, and it only ever applies to a new number.
pub(crate) fn resolve_expiry_date(
    request: &CreateCertificateRequest,
    date_of_test: chrono::NaiveDate,
    warnings: &mut Vec<String>,
) -> Option<chrono::NaiveDate> {
    if let Some(given) = request.expiry_date {
        return Some(given);
    }
    let (body, years) =
        wms_core::registers::cert_issuer_validity_years(request.issuer_cert_no.as_deref())?;
    warnings.push(format!(
        "The printed expiry date was suggested from the issuing body's own validity ({body}, {years} year(s))."
    ));
    Some(wms_core::registers::cert_add_years(date_of_test, years))
}

pub(crate) fn certificate_unique_error(
    _constraint: &str,
    issuer_cert_no: Option<&str>,
) -> ApiError {
    let field = "issuerCertNo";
    let message = format!(
        "Certificate number '{}' already exists — numbers are unique.",
        issuer_cert_no.unwrap_or_default()
    );
    unique_violation(field, message)
}

pub(crate) fn cert_write_error(error: DbError, issuer_cert_no: Option<&str>) -> ApiError {
    if let Some(constraint) = constraint_of(&error)
        && (constraint == "uq_certificate_org_issuer" || constraint == "idx_cert_issuer")
    {
        return certificate_unique_error(constraint, issuer_cert_no);
    }
    ApiError::from(error)
}

/// Add a qualification to a welder. The origin decides WHICH rules apply, so
/// it is settled before anything else is checked.
pub async fn create_certificate(
    pool: &PgPool,
    welder_id: i64,
    request: &CreateCertificateRequest,
    user: &CurrentUser,
) -> ApiResult<(String, CertificateDto, Vec<String>)> {
    ensure_manage_people(user)?;

    // The holder must exist in the caller's organisation. .NET answers this
    // through the SAME 400 validation envelope as a bad field, not a 404.
    let holder = find_welder(pool, welder_id, user.org_id).await?;
    let mut errors = BTreeMap::new();
    if holder.is_none() {
        errors.insert(
            "welder".into(),
            "The certificate holder does not exist in the roster.".into(),
        );
        return Err(ApiError::validation(errors));
    }

    let mut warnings = Vec::new();
    let discipline = request.discipline.as_deref().unwrap_or_default().trim();
    let process = request.process.as_deref().unwrap_or_default().trim();
    let position = request.position.as_deref().unwrap_or_default().trim();
    let code = request.code.as_deref().unwrap_or_default().trim();
    if discipline.is_empty() {
        errors.insert("discipline".into(), "Discipline is required.".into());
    }
    if process.is_empty() {
        errors.insert("process".into(), "Process is required.".into());
    }
    if position.is_empty() {
        errors.insert("position".into(), "Position is required.".into());
    }
    if code.is_empty() {
        errors.insert("code".into(), "Code is required.".into());
    }

    let origin = wms_core::registers::origin_canonical(request.origin.as_deref())
        .unwrap_or(wms_core::registers::ORIGIN_DEFAULT);

    // The contract's dateOfTest is required; a missing member never reaches
    // this rule (the deserializer refuses first), and the default-day check
    // keeps the port honest about the one value .NET binds as a default.
    let Some(date_of_test) = request.date_of_test else {
        errors.insert(
            "dateOfTest".into(),
            "Date of test must be a valid date in YYYY-MM-DD format.".into(),
        );
        return Err(ApiError::validation(errors));
    };
    let (valid_until, mut policy_warnings, policy_errors) =
        resolve_valid_until(request, date_of_test, origin);
    warnings.append(&mut policy_warnings);
    for (key, message) in policy_errors {
        errors.insert(key, message);
    }

    if errors.is_empty()
        && let Some(until) = valid_until
        && !date_is_default(date_of_test)
        && until < date_of_test
    {
        errors.insert(
            "validUntil".into(),
            "Valid until must be on or after the date of test.".into(),
        );
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let valid_until = valid_until.expect("no error leaves the policy date resolved");

    let expiry_date = resolve_expiry_date(request, date_of_test, &mut warnings);

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "INSERT INTO certificate (
             org_id, welder_id, discipline, process, \"position\", code, base_metal, od_range,
             thickness_range, backing, consumable_range, date_of_test, valid_until, expiry_date,
             issuer_cert_no, wqt_ref, issued_in_project, origin, qualified_position, note,
             created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $21)
         RETURNING id, to_jsonb(certificate)::text AS doc",
    )
    .bind(user.org_id)
    .bind(welder_id)
    .bind(discipline)
    .bind(process)
    .bind(position)
    .bind(code)
    .bind(clean(&request.base_metal))
    .bind(clean(&request.od_range))
    .bind(clean(&request.thickness_range))
    .bind(clean(&request.backing))
    .bind(clean(&request.consumable_range))
    .bind(date_of_test)
    .bind(valid_until)
    .bind(expiry_date)
    .bind(clean(&request.issuer_cert_no))
    .bind(clean(&request.wqt_ref))
    .bind(clean(&request.issued_in_project))
    .bind(origin)
    .bind(clean(&request.qualified_position))
    .bind(clean(&request.note))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    // The message echoes the RAW request value, the way the .NET
             // PeopleService writes {request.IssuerCertNo} — the caller's own
             // bytes, not a normalised copy.
             .map_err(|error| cert_write_error(error, request.issuer_cert_no.as_deref()))?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "certificate",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let created = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The certificate vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_certificate_dto(&created), warnings))
}

/// Change a qualification. The 180-day policy applies to an EDIT as well as a
/// create: a certificate cannot be edited into a state the policy forbids.
pub async fn update_certificate(
    pool: &PgPool,
    id: i64,
    request: &UpdateCertificateRequest,
    user: &CurrentUser,
) -> ApiResult<(String, CertificateDto, Vec<String>)> {
    ensure_manage_people(user)?;
    let current = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such certificate."))?;

    let mut errors = BTreeMap::new();
    let discipline = merged(request.discipline.as_deref(), Some(&current.discipline));
    let process = merged(request.process.as_deref(), Some(&current.process));
    let position = merged(request.position.as_deref(), Some(&current.position));
    let code = merged(request.code.as_deref(), Some(&current.code));
    if discipline.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("discipline".into(), "Discipline is required.".into());
    }
    if process.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("process".into(), "Process is required.".into());
    }
    if position.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("position".into(), "Position is required.".into());
    }
    if code.as_deref().unwrap_or_default().trim().is_empty() {
        errors.insert("code".into(), "Code is required.".into());
    }

    let origin = match request.origin.as_deref() {
        None => current.origin.clone(),
        Some(text) => wms_core::registers::origin_canonical(Some(text))
            .unwrap_or(wms_core::registers::ORIGIN_DEFAULT)
            .to_string(),
    };

    let date_of_test = request.date_of_test.unwrap_or(current.date_of_test);
    let valid_until = request.valid_until.unwrap_or(current.valid_until);

    // The rule lives in wms_core so the create path and any later import
    // enforce exactly the same thing, including the date-before-test case.
    if let Some(problem) =
        wms_core::registers::cert_valid_until_problem(date_of_test, valid_until, Some(&origin))
    {
        errors.insert("validUntil".into(), problem);
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let base_metal = merged(request.base_metal.as_deref(), current.base_metal.as_deref());
    let od_range = merged(request.od_range.as_deref(), current.od_range.as_deref());
    let thickness_range = merged(
        request.thickness_range.as_deref(),
        current.thickness_range.as_deref(),
    );
    let backing = merged(request.backing.as_deref(), current.backing.as_deref());
    let consumable_range = merged(
        request.consumable_range.as_deref(),
        current.consumable_range.as_deref(),
    );
    let expiry_date = request.expiry_date.or(current.expiry_date);
    let issuer_cert_no = merged(
        request.issuer_cert_no.as_deref(),
        current.issuer_cert_no.as_deref(),
    );
    let wqt_ref = merged(request.wqt_ref.as_deref(), current.wqt_ref.as_deref());
    let issued_in_project = merged(
        request.issued_in_project.as_deref(),
        current.issued_in_project.as_deref(),
    );
    let qualified_position = merged(
        request.qualified_position.as_deref(),
        current.qualified_position.as_deref(),
    );
    let note = merged(request.note.as_deref(), current.note.as_deref());

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM certificate t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE certificate AS t
         SET discipline = $3, process = $4, \"position\" = $5, code = $6,
             base_metal = $7, od_range = $8, thickness_range = $9, backing = $10,
             consumable_range = $11, date_of_test = $12, valid_until = $13, expiry_date = $14,
             issuer_cert_no = $15, wqt_ref = $16, issued_in_project = $17, origin = $18,
             qualified_position = $19, note = $20,
             updated_at = now(), updated_by = $21,
             version = version + 1
         FROM snapshot
         WHERE id = $1 AND org_id = $2 AND version = $22
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc",
    )
    .bind(id)
    .bind(user.org_id)
    .bind(discipline.as_deref().map(str::trim))
    .bind(process.as_deref().map(str::trim))
    .bind(position.as_deref().map(str::trim))
    .bind(code.as_deref().map(str::trim))
    .bind(&base_metal)
    .bind(&od_range)
    .bind(&thickness_range)
    .bind(&backing)
    .bind(&consumable_range)
    .bind(date_of_test)
    .bind(valid_until)
    .bind(expiry_date)
    .bind(&issuer_cert_no)
    .bind(&wqt_ref)
    .bind(&issued_in_project)
    .bind(&origin)
    .bind(&qualified_position)
    .bind(&note)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    // The message echoes the RAW request value, the way the .NET
    // PeopleService writes {request.IssuerCertNo} — the caller's own
    // bytes, not a normalised copy.
    .map_err(|error| cert_write_error(error, request.issuer_cert_no.as_deref()))?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(
            certificate_version_conflict(pool, id, request.version, user.org_id, &current).await?,
        );
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "certificate",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| {
            ApiError::new_internal("The certificate vanished right after it was written.")
        })?;
    Ok((new_operation_id(), to_certificate_dto(&after), Vec::new()))
}

/// Take a certificate out of circulation without erasing it. A certificate
/// registered in a project is part of that project's record.
pub async fn delete_certificate(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &CurrentUser,
) -> ApiResult<()> {
    ensure_manage_people(user)?;
    let current = find_certificate(pool, id, user.org_id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such certificate."))?;

    let entries: i64 = crate::db::query_scalar(
        "SELECT COUNT(*) FROM register_entry WHERE cert_id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if entries > 0 {
        return Err(ApiError::rejected_by_rule(format!(
            "This certificate is registered in {entries} project register entry/entries \
             and cannot be deleted. Remove it from the register first."
        )));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM certificate t WHERE t.id = $1 AND t.org_id = $2
         )
         UPDATE certificate AS t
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
        return Err(certificate_version_conflict(pool, id, version, user.org_id, &current).await?);
    };
    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    record_audit(
        &mut tx,
        user.org_id,
        "certificate",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn certificate_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    org_id: i64,
    current: &CertificateRow,
) -> ApiResult<ApiError> {
    let fresh = find_certificate(pool, id, org_id)
        .await?
        .unwrap_or_else(|| current.clone());
    let changed_by = changed_by_ref(pool, fresh.updated_by).await?;
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else");
    Ok(ApiError::conflict(
        format!("This certificate was changed by {who} while you were editing it."),
        ConflictBody {
            resource: "certificate".into(),
            id,
            expected_version,
            current_version: fresh.version,
            changed_by,
            changed_at: Some(fresh.updated_at),
            changed_fields: Vec::new(),
            current: Some(
                serde_json::to_value(to_certificate_dto(&fresh)).expect("a DTO serializes"),
            ),
        },
    ))
}
