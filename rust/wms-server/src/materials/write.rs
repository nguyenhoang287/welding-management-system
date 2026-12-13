use super::*;

// -------------------------------------------------------------- the writes

/// Add a heat. Returns the row as the database now holds it — schema defaults
/// included — never what the caller meant to write.
pub async fn create(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateMaterialRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<MaterialDto> {
    let mut errors = wms_core::materials::validate(wms_core::materials::MaterialFields {
        heat_no: request.heat_no.as_deref(),
        qty: qty_sign(request.qty),
        unit: request.unit.as_deref(),
        mtc_no: request.mtc_no.as_deref(),
        description: request.description.as_deref(),
        grade: request.grade.as_deref(),
        spec: request.spec.as_deref(),
        size: request.size.as_deref(),
        location: request.location.as_deref(),
    });
    merge_into(
        &mut errors,
        validate_extra(project.field_sets.as_ref(), request.extra.as_ref()),
    );
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let extra_json = extra_value(request.extra.as_ref());
    let heat_no = request
        .heat_no
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH inserted AS (
             INSERT INTO material_item (project_id, heat_no, mtc_no, description, grade, spec, size,
                                        qty, unit, received_date, location,
                                        extra_json, created_by, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)
             RETURNING id, to_jsonb(material_item)::text AS doc
         )
         SELECT i.id, i.doc, (SELECT org_id FROM project WHERE id = $1) AS org_id
         FROM inserted i",
    )
    .bind(project.id)
    .bind(&heat_no)
    .bind(clean(&request.mtc_no))
    .bind(clean(&request.description))
    .bind(clean(&request.grade))
    .bind(clean(&request.spec))
    .bind(clean(&request.size))
    .bind(request.qty)
    .bind(clean(&request.unit))
    .bind(request.received_date)
    .bind(clean(&request.location))
    .bind(extra_json)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_write_error)?;
    let id: i64 = row.get("id");
    let doc = audit_document_from_row(&row, "doc")?;
    let org_id: i64 = row.get("org_id");

    record_audit(
        &mut tx,
        org_id,
        "material",
        "create",
        None,
        Some(&doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let fresh = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The heat vanished right after it was written."))?;
    Ok(to_dto(&fresh))
}

/// Change a heat. `Ok` carries the row after the write; a stale version is the
/// 409 the `ConflictFactory` builds — the server's current row in FULL, with
/// the name of whoever moved it.
pub async fn update(
    pool: &PgPool,
    id: i64,
    request: &UpdateMaterialRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<MaterialDto> {
    let current = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such material."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_write_permission(pool, user, &project.code).await?;

    // Absent fields stay as they are; present ones are cleaned before the row
    // takes them. An explicitly EMPTY string is a clear — the request carried
    // the field, and empty means the caller wants it gone.
    let heat_no = match request.heat_no.as_deref() {
        None => current.heat_no.clone(),
        Some(value) => value.trim().to_string(),
    };
    let mtc_no = merged(request.mtc_no.as_deref(), current.mtc_no.as_deref());
    let description = merged(
        request.description.as_deref(),
        current.description.as_deref(),
    );
    let grade = merged(request.grade.as_deref(), current.grade.as_deref());
    let spec = merged(request.spec.as_deref(), current.spec.as_deref());
    let size = merged(request.size.as_deref(), current.size.as_deref());
    let qty = request.qty.unwrap_or(current.qty);
    let unit = merged(request.unit.as_deref(), current.unit.as_deref());
    let received_date = request.received_date.unwrap_or(current.received_date);
    let location = merged(request.location.as_deref(), current.location.as_deref());
    let extra_json = match request.extra.as_ref() {
        None => current.extra_json.clone(),
        Some(extra) => extra_value(Some(extra)),
    };

    let mut errors = wms_core::materials::validate(wms_core::materials::MaterialFields {
        heat_no: Some(&heat_no),
        qty: qty_sign(qty),
        unit: unit.as_deref(),
        mtc_no: mtc_no.as_deref(),
        description: description.as_deref(),
        grade: grade.as_deref(),
        spec: spec.as_deref(),
        size: size.as_deref(),
        location: location.as_deref(),
    });
    if request.extra.is_some() {
        merge_into(
            &mut errors,
            validate_extra(project.field_sets.as_ref(), request.extra.as_ref()),
        );
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM material_item t WHERE t.id = $2
         )
         UPDATE material_item AS t
         SET heat_no = $1, mtc_no = $3, description = $4, grade = $5, spec = $6, size = $7,
             qty = $8, unit = $9, received_date = $10, location = $11,
             extra_json = $12,
             updated_at = now(), updated_by = COALESCE($13, updated_by),
             version = version + 1
         FROM snapshot
         WHERE id = $2 AND version = $14
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS tenant_id",
    )
    .bind(&heat_no)
    .bind(id)
    .bind(&mtc_no)
    .bind(&description)
    .bind(&grade)
    .bind(&spec)
    .bind(&size)
    .bind(qty)
    .bind(&unit)
    .bind(received_date)
    .bind(&location)
    .bind(extra_json)
    .bind(user.id)
    .bind(request.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_write_error)?;

    let Some(row) = row else {
        // A stale version changed nothing — the transaction ends with no audit
        // row, because a refused write must not leave a record saying it happened.
        tx.rollback().await.ok();
        return Err(stale_version_conflict(pool, id, request.version, &current).await?);
    };

    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let tenant_id: i64 = row.get("tenant_id");
    record_audit(
        &mut tx,
        tenant_id,
        "material",
        "update",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;

    let after = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::new_internal("The heat vanished right after it was written."))?;
    Ok(to_dto(&after))
}

/// Remove a heat — a soft delete, so trace reports can still name what the
/// heat once was. The route answers 204: a body would invite a client to show
/// a row the server has already removed from every list.
pub async fn soft_delete(
    pool: &PgPool,
    id: i64,
    version: i32,
    user: &crate::auth::CurrentUser,
) -> ApiResult<()> {
    let current = find_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No such material."))?;
    let project = find_project_by_id(pool, current.project_id, user.org_id).await?;
    ensure_write_permission(pool, user, &project.code).await?;

    let mut tx = pool.begin().await?;
    let row = crate::db::query(
        "WITH snapshot AS MATERIALIZED (
             SELECT to_jsonb(t)::text AS doc FROM material_item t WHERE t.id = $2
         )
         UPDATE material_item AS t
         SET deleted_at = now(), deleted_by = $1,
             updated_at = now(), updated_by = $1,
             version = version + 1
         FROM snapshot
         WHERE id = $2 AND version = $3
         RETURNING snapshot.doc AS before_doc, to_jsonb(t)::text AS after_doc,
                   (SELECT org_id FROM project p WHERE p.id = t.project_id) AS tenant_id",
    )
    .bind(user.id)
    .bind(id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        tx.rollback().await.ok();
        return Err(stale_version_conflict(pool, id, version, &current).await?);
    };

    let before_doc = audit_document_from_row(&row, "before_doc")?;
    let after_doc = audit_document_from_row(&row, "after_doc")?;
    let tenant_id: i64 = row.get("tenant_id");
    record_audit(
        &mut tx,
        tenant_id,
        "material",
        "delete",
        Some(&before_doc),
        Some(&after_doc),
        user.id,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The 409 the client can act on: the row's current state in full, and the
/// NAME of whoever changed it — "changed by somebody else" without a name is a
/// message nobody can act on. The .NET `ConflictFactory` returns the same body
/// for both reasons a version check can fail (row moved on, row deleted): a
/// deleted row still answers with the state the caller last saw.
pub(super) async fn stale_version_conflict(
    pool: &PgPool,
    id: i64,
    expected_version: i32,
    current: &MaterialRow,
) -> ApiResult<ApiError> {
    // A re-read first: the row that beat the caller may have moved further on.
    let fresh = find_row(pool, id).await?.unwrap_or_else(|| current.clone());
    let changed_by = match fresh.updated_by {
        None => None,
        Some(user_id) => crate::db::query("SELECT id, display_name FROM app_user WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?
            .map(|row| wms_contract::UserRef {
                user_id: row.get("id"),
                display_name: row.get("display_name"),
            }),
    };
    let who = changed_by
        .as_ref()
        .map(|user| user.display_name.as_str())
        .unwrap_or("somebody else")
        .to_string();
    let body = ConflictBody {
        resource: "material".into(),
        id,
        expected_version,
        current_version: fresh.version,
        changed_by,
        changed_at: Some(fresh.updated_at),
        changed_fields: Vec::new(),
        current: Some(serde_json::to_value(to_dto(&fresh)).expect("a DTO serializes")),
    };
    Ok(ApiError::conflict(
        format!("This material was changed by {who} while you were editing it."),
        body,
    ))
}

/// One audit entry, written on the SAME transaction as the change. `None`
/// operation id matches the .NET repositories, which record the operation id
/// only for imports.
pub(super) async fn record_audit(
    tx: &mut crate::db::Transaction<'_, crate::db::Postgres>,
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

/// A unique-key collision is 422, not 500: the heat number is the key a trace
/// runs on, and a duplicate is content the caller chose, not a server bug.
/// Every other refusal keeps its shape.
pub(super) fn map_write_error(error: crate::db::Error) -> ApiError {
    if let crate::db::Error::Database(ref database_error) = error
        && database_error.is_unique_violation()
    {
        let constraint = database_error
            .constraint()
            .unwrap_or("unnamed constraint")
            .to_string();
        let message = format!("A row with the same unique key already exists ({constraint}).");
        return ApiError::unique_violation(Some(heat_field_of(&constraint)), message);
    }
    ApiError::from(error)
}

/// The client field the collision is about — always the heat for this table.
/// The .NET field map has one entry (`idx_material_item_heat` ⇒ `heatNo`), and
/// its fallback for an index it does not know is the same key, so an index the
/// map never heard of still reports the heat.
pub(super) fn heat_field_of(constraint: &str) -> &'static str {
    match constraint {
        "idx_material_item_heat" => "heatNo",
        _ => "heatNo",
    }
}

// ------------------------------------------------------------- value rules

/// The rule reads only the sign of the quantity — see `wms_core::materials`.
pub(super) fn qty_sign(qty: Option<Decimal>) -> Option<wms_core::materials::QtySign> {
    qty.map(|qty| {
        if qty.is_sign_negative() {
            wms_core::materials::QtySign::Negative
        } else {
            wms_core::materials::QtySign::NonNegative
        }
    })
}

pub(super) fn clean(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// A present request value replaces the stored one (trimmed, empty → null); an
/// absent one leaves the stored value alone. `None` means "the request did not
/// name the field"; `Some("")` means "the caller wants it cleared".
pub(super) fn merged(request: Option<&str>, current: Option<&str>) -> Option<String> {
    match request {
        None => current.map(str::to_string),
        Some(value) => match value.trim() {
            "" => None,
            trimmed => Some(trimmed.to_string()),
        },
    }
}

/// The custom values of one row, checked against the project's field set — the
/// port of `EntityFieldSetRules.ValidateExtra`. A key the set does not define
/// is refused: the row's extra values are not a place to smuggle untyped data
/// past the definitions.
pub(super) fn validate_extra(
    field_sets: Option<&Value>,
    extra: Option<&serde_json::Map<String, Value>>,
) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    let Some(extra) = extra else {
        return errors;
    };
    if extra.is_empty() {
        return errors;
    }

    // First definition wins: a stored blob can carry two custom defs differing
    // only by case, and a read-path rule that crashed on that would take the
    // write down with it (500 instead of an envelope).
    let mut defined: BTreeMap<String, String> = BTreeMap::new();
    for field in custom_fields_of(field_sets) {
        defined
            .entry(field.key.to_lowercase())
            .or_insert_with(|| field.type_.clone());
    }

    for (key, value) in extra {
        let Some(type_) = defined.get(&key.to_lowercase()) else {
            errors.insert(
                format!("extra.{key}"),
                format!("'{key}' is not a column this project has defined."),
            );
            continue;
        };
        match type_.as_str() {
            "Number" if !value.is_number() && !value.is_null() => {
                errors.insert(
                    format!("extra.{key}"),
                    format!("'{key}' holds a number; that value is not one."),
                );
            }
            "Date" if value.is_string() && !is_iso_date(value.as_str().unwrap_or_default()) => {
                errors.insert(
                    format!("extra.{key}"),
                    format!(
                        "'{key}' holds a date (yyyy-MM-dd); '{}' is not one.",
                        value.as_str().unwrap_or_default()
                    ),
                );
            }
            "Date" if !value.is_string() && !value.is_null() => {
                errors.insert(
                    format!("extra.{key}"),
                    format!("'{key}' holds a date written as text."),
                );
            }
            _ => {}
        }
    }
    errors
}

pub(super) struct CustomField {
    key: String,
    type_: String,
}

/// The custom column definitions one entity lives under, read out of
/// `project.field_sets` — a JSON block keyed by the entity's canonical name
/// ("Material"), each with `hiddenColumns` and `customFields`. Anything missing
/// or unreadable is an empty set, never a refusal: a project that has not
/// touched the field-set screen has no custom columns.
/// The import-facing view of one project's field set.
///
/// <para>An unreadable block is an empty set, not an error, so a project that
/// never opened the column dialog still has the canonical columns only.</para>
pub fn field_set_for(
    project: &ProjectRef,
    entity: &str,
) -> ApiResult<wms_core::imports::EntityFieldSet> {
    let Some(sets) = project.field_sets.as_ref() else {
        return Ok(wms_core::imports::EntityFieldSet::default());
    };
    let Some(block) = sets.get(entity) else {
        return Ok(wms_core::imports::EntityFieldSet::default());
    };
    Ok(serde_json::from_value(block.clone()).unwrap_or_default())
}

pub(super) fn custom_fields_of(field_sets: Option<&Value>) -> Vec<CustomField> {
    let Some(block) = field_sets.and_then(|sets| sets.get("Material")) else {
        return Vec::new();
    };
    let Some(fields) = block.get("customFields").and_then(Value::as_array) else {
        return Vec::new();
    };
    fields
        .iter()
        .filter_map(|field| {
            let key = field.get("key").and_then(Value::as_str)?.to_string();
            let type_ = field
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("Text")
                .to_string();
            Some(CustomField { key, type_ })
        })
        .collect()
}

/// A date in the shape the exports write: `yyyy-MM-dd`, all ten characters, no
/// single-digit month or day. chrono's own pattern parser would take "2026-2-3"
/// — .NET's `TryParseExact` refuses it, so the extra shape check keeps the two
/// servers honest about the same strings.
pub(super) fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || bytes[7] != b'-'
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// The stored form of a row's extra values: `null` when there is nothing, the
/// object verbatim when there is. An empty object is nothing — .NET stores
/// `null` for it, and a stored `{}` would make every read answer `"extra": {}`
/// where the .NET one answers `"extra": null`.
pub(super) fn extra_value(extra: Option<&serde_json::Map<String, Value>>) -> Option<Value> {
    let extra = extra?;
    if extra.is_empty() {
        return None;
    }
    Some(Value::Object(extra.clone()))
}

/// A row document from PostgreSQL is an audit snapshot, not a wire DTO. Its
/// NUMERIC values can exceed JSON's exact-integer range; the workspace enables
/// serde_json's arbitrary-precision representation so the stored evidence keeps
/// the exact text PostgreSQL returned instead of rounding through a float.
pub(super) fn audit_document_from_row(row: &crate::db::PgRow, column: &str) -> ApiResult<Value> {
    let text: String = row.get(column);
    serde_json::from_str(&text).map_err(|_| {
        ApiError::new_internal("The written material row could not be read for its audit entry.")
    })
}

pub(super) fn merge_into(target: &mut BTreeMap<String, String>, more: BTreeMap<String, String>) {
    for (key, message) in more {
        target.entry(key).or_insert(message);
    }
}
