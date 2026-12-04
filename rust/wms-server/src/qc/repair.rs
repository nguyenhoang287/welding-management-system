use super::*;

/// The qualification document beside one repair — the row, its WPS revision
/// and its certificate in one read (`GetRepairQualification`). The stored
/// requirements line is parsed in Rust rather than with the SQL
/// `regexp_replace`: both servers take everything after the LAST
/// `\n{"process"` marker, and a hand-edited row just means NotJudged.
pub(crate) async fn repair_qualification(
    executor: &mut PgConnection,
    project_id: i64,
    repair_id: i64,
) -> ApiResult<Option<QualificationRow>> {
    let row = crate::db::query(
        "SELECT rp.id, rp.weld_map_drawing_no, rp.joint_no, rp.repair_date,
                rp.welder_id, rp.wps_revision_id, rp.certificate_id, rp.notes,
                rev.process AS wps_process, rev.\"position\" AS wps_position,
                rev.base_material AS wps_base_material,
                rev.thickness_range AS wps_thickness, rev.od_range AS wps_od,
                rev.backing AS wps_backing, rev.status AS wps_status,
                c.process AS cert_process, c.\"position\" AS cert_position,
                c.base_metal AS cert_material, c.thickness_range AS cert_thickness,
                c.od_range AS cert_od, c.backing AS cert_backing,
                c.date_of_test AS cert_issued, c.valid_until AS cert_valid
         FROM qc_repair rp
         LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id AND rev.deleted_at IS NULL
         LEFT JOIN certificate c ON c.id = rp.certificate_id AND c.deleted_at IS NULL
         WHERE rp.project_id = $1 AND rp.id = $2",
    )
    .bind(project_id)
    .bind(repair_id)
    .fetch_optional(&mut *executor)
    .await?;
    Ok(row.map(map_qualification))
}

/// The qualification document for the references a repair REQUEST carries —
/// the write gate reads the row that welder + WPS + certificate would produce
/// at the repair date (`GetQualificationForReferences`). No matching triple
/// means no qualification, and the rules answer NotJudged.
async fn qualification_for_references(
    executor: &mut PgConnection,
    project_id: i64,
    welder_id: i64,
    wps_revision_id: i64,
    certificate_id: i64,
) -> ApiResult<Option<QualificationRangeInput>> {
    // The repair row does not exist yet at this gate, so it cannot be part of
    // the lookup. The triple `wps + certificate + welder` IS the qualification
    // document the proposed repair would rely on.
    let row = crate::db::query(
        "SELECT rev.process AS wps_process, rev.\"position\" AS wps_position,
                rev.base_material AS wps_base_material,
                rev.thickness_range AS wps_thickness, rev.od_range AS wps_od,
                rev.backing AS wps_backing, rev.status AS wps_status,
                c.process AS cert_process, c.\"position\" AS cert_position,
                c.base_metal AS cert_material, c.thickness_range AS cert_thickness,
                c.od_range AS cert_od, c.backing AS cert_backing,
                c.date_of_test AS cert_issued, c.valid_until AS cert_valid
         FROM wps_revision rev
         JOIN wps_document d ON d.id = rev.wps_document_id
         JOIN certificate c ON c.id = $4
         JOIN welder w ON w.id = $2
         WHERE rev.id = $3 AND rev.project_id = $1 AND rev.deleted_at IS NULL
           AND d.project_id = $1 AND d.deleted_at IS NULL
           AND c.deleted_at IS NULL AND c.welder_id = w.id
         LIMIT 1",
    )
    .bind(project_id)
    .bind(welder_id)
    .bind(wps_revision_id)
    .bind(certificate_id)
    .fetch_optional(&mut *executor)
    .await?;
    Ok(row.map(|row| QualificationRangeInput {
        process: row
            .get::<Option<String>, _>("cert_process")
            .or_else(|| row.get("wps_process")),
        position: row
            .get::<Option<String>, _>("cert_position")
            .or_else(|| row.get("wps_position")),
        base_material: row
            .get::<Option<String>, _>("cert_material")
            .or_else(|| row.get("wps_base_material")),
        thickness_range: row
            .get::<Option<String>, _>("cert_thickness")
            .or_else(|| row.get("wps_thickness")),
        outside_diameter_range: row
            .get::<Option<String>, _>("cert_od")
            .or_else(|| row.get("wps_od")),
        backing: row
            .get::<Option<String>, _>("cert_backing")
            .or_else(|| row.get("wps_backing")),
        issued_date: row.get("cert_issued"),
        valid_until: row.get("cert_valid"),
        wps_status: row.get("wps_status"),
    }))
}

/// Open a repair/rework action from unresolved evidence (`quality.edit`, 201
/// on commit). The source must be a Reject/Repair/Rework result, the repair
/// date may not precede the inspection, and the qualification gate is a WRITE
/// gate: a repair is a real welding action, so work without a complete
/// eligible certificate/WPS at the repair date is refused — missing data is
/// `NotJudged`, never quietly allowed. The weld-map requirements at the
/// repair date are frozen into the stored notes as a machine-read JSON line
/// so later weld-map revisions cannot change what the gate judged.
pub async fn create_repair(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateRepairRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<RepairDto> {
    gate_edit(user, map, project)?;
    let errors = InspectionLifecycleRules::validate_repair(Some(&QcRepairInput {
        inspection_id: Some(request.inspection_id),
        repair_date: Some(request.repair_date),
        welder_id: request.welder_id,
        wps_revision_id: request.wps_revision_id,
        certificate_id: request.certificate_id,
        required_reexam_method: Some(method_label(request.required_reexam_method).to_string()),
        notes: request.notes.clone(),
    }));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut tx = pool.begin().await?;
    let inspection = lock_inspection(&mut *tx, project.id, request.inspection_id).await?;
    let Some(result_id) = inspection.result_inspection_id else {
        return Err(ApiError::rejected_by_rule(
            "A repair can only be created from a recorded inspection result.",
        ));
    };
    let Some(inspected) = inspection.inspection_date else {
        return Err(ApiError::rejected_by_rule(
            "The source inspection has no result date.",
        ));
    };
    if let Some(message) = InspectionLifecycleRules::can_create_repair(
        &QcRepairInput {
            inspection_id: Some(request.inspection_id),
            repair_date: Some(request.repair_date),
            welder_id: request.welder_id,
            wps_revision_id: request.wps_revision_id,
            certificate_id: request.certificate_id,
            required_reexam_method: Some(method_label(request.required_reexam_method).to_string()),
            notes: request.notes.clone(),
        },
        &inspection.result,
        inspected,
    )
    .into_iter()
    .next()
    {
        return Err(ApiError::rejected_by_rule(message));
    }

    // Welder and certificate registers are organisation-owned, not
    // project-owned: a valid id from another company is still invalid here.
    if let Some(welder_id) = request.welder_id {
        let belongs: bool = crate::db::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM welder WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL)",
        )
        .bind(welder_id)
        .bind(project.org_id)
        .fetch_one(&mut *tx)
        .await?;
        if !belongs {
            return Err(ApiError::invalid(
                "welderId",
                "Welder was not found in this project's organisation.",
            ));
        }
        if let Some(certificate_id) = request.certificate_id {
            let belongs: Option<i64> = crate::db::query_scalar(
                "SELECT welder_id FROM certificate
                 WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL",
            )
            .bind(certificate_id)
            .bind(project.org_id)
            .fetch_optional(&mut *tx)
            .await?;
            if belongs != Some(welder_id) {
                return Err(ApiError::invalid(
                    "certificateId",
                    "Certificate was not found for this welder in this project's organisation.",
                ));
            }
        }
    } else if request.certificate_id.is_some() {
        return Err(ApiError::invalid(
            "certificateId",
            "Select a welder before selecting a certificate.",
        ));
    }
    if let Some(wps_revision_id) = request.wps_revision_id {
        let exists: bool = crate::db::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM wps_revision
             WHERE id = $1 AND project_id = $2 AND deleted_at IS NULL)",
        )
        .bind(wps_revision_id)
        .bind(project.id)
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            return Err(ApiError::invalid(
                "wpsRevisionId",
                "WPS revision was not found in this project.",
            ));
        }
    }

    // The qualification write gate. The job as the caller states it is
    // completed from the weld-map requirements for the joint, then judged
    // against the certificate/WPS the references name.
    let requirements = joint_requirements(
        &mut *tx,
        project.id,
        &inspection.weld_map_drawing_no,
        &inspection.joint_no,
    )
    .await?;
    let job = QualificationJobInput {
        action_date: Some(request.repair_date),
        process: clean(request.process.as_deref()).or(requirements.process.clone()),
        position: clean(request.position.as_deref()).or(requirements.position.clone()),
        base_material: clean(request.base_material.as_deref())
            .or(requirements.base_material.clone()),
        thickness: request.thickness.map(decimal_of).or(requirements.thickness),
        outside_diameter: request
            .outside_diameter
            .map(decimal_of)
            .or(requirements.outside_diameter),
        backing: clean(request.backing.as_deref()).or(requirements.backing.clone()),
    };
    let qualification = qualification_for_references(
        &mut *tx,
        project.id,
        request.welder_id.unwrap_or_default(),
        request.wps_revision_id.unwrap_or_default(),
        request.certificate_id.unwrap_or_default(),
    )
    .await?;
    let gate = QualificationRangeRules::judgement(Some(&job), qualification.as_ref());
    if gate.decision != QualificationDecision::Eligible {
        return Err(ApiError::rejected_by_rule(format!(
            "Qualification {}: {}",
            decision_label(gate.decision),
            gate.reasons.join(" ")
        )));
    }

    // Freeze the requirements the gate judged against. The caller's own notes
    // stay first, verbatim after trim; the JSON line rides after a newline.
    let snapshot = requirement_snapshot(
        job.process.as_deref(),
        job.position.as_deref(),
        job.base_material.as_deref(),
        job.thickness,
        job.outside_diameter,
        job.backing.as_deref(),
    );
    let stored_notes = format!(
        "{}\n{snapshot}",
        request.notes.as_deref().map(str::trim).unwrap_or_default()
    );

    let inserted = crate::db::query(
        "INSERT INTO qc_repair (inspection_id, project_id, weld_map_drawing_no, joint_no,
                repair_date, welder_id, wps_revision_id, certificate_id,
                required_reexam_method, notes, created_by)
         VALUES ($1, $2, $3::citext, $4::citext, $5, $6, $7, $8, $9, $10, $11)
         RETURNING id",
    )
    .bind(result_id)
    .bind(project.id)
    .bind(&inspection.weld_map_drawing_no)
    .bind(&inspection.joint_no)
    .bind(request.repair_date)
    .bind(request.welder_id)
    .bind(request.wps_revision_id)
    .bind(request.certificate_id)
    .bind(method_label(request.required_reexam_method))
    .bind(stored_notes)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| map_qc_write_error(error, None))?;
    let id: i64 = inserted.get("id");

    let after = read_repair(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_repair",
            action: "Created",
            before: None,
            after: repair_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    to_repair_dto(&after)
}

/// Read-only qualification assessment at an action date (`quality.view`).
/// Missing data answers `NotJudged` — never `Eligible`; the gate's whole
/// contract with engineering is that it cannot be talked into approving.
pub async fn check_qualification(
    pool: &PgPool,
    project: &ProjectRef,
    repair_id: i64,
    request: &CheckQualificationRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<QualificationDto> {
    gate_view(user, map, project)?;
    let mut errors = BTreeMap::new();
    if repair_id < 1 {
        errors.insert("repairId".to_string(), "Repair is invalid.".to_string());
    }
    if request.action_date < NaiveDate::from_ymd_opt(2000, 1, 1).expect("calendar minimum")
        || request.action_date > NaiveDate::from_ymd_opt(2100, 12, 31).expect("calendar maximum")
    {
        errors.insert(
            "actionDate".to_string(),
            "Action date is outside the supported range.".to_string(),
        );
    }
    if let Some(value) = clean(request.process.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_CODE_LENGTH)
    {
        errors.insert(
            "process".to_string(),
            format!(
                "Process must be at most {} characters.",
                InspectionLifecycleRules::MAX_CODE_LENGTH
            ),
        );
        let _ = value;
    }
    if let Some(value) = clean(request.position.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_CODE_LENGTH)
    {
        errors.insert(
            "position".to_string(),
            format!(
                "Position must be at most {} characters.",
                InspectionLifecycleRules::MAX_CODE_LENGTH
            ),
        );
        let _ = value;
    }
    if let Some(value) = clean(request.backing.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_CODE_LENGTH)
    {
        errors.insert(
            "backing".to_string(),
            format!(
                "Backing must be at most {} characters.",
                InspectionLifecycleRules::MAX_CODE_LENGTH
            ),
        );
        let _ = value;
    }
    if let Some(value) = clean(request.base_material.as_deref())
        .filter(|value| value.chars().count() > InspectionLifecycleRules::MAX_NAME_LENGTH)
    {
        errors.insert(
            "baseMaterial".to_string(),
            format!(
                "Base material must be at most {} characters.",
                InspectionLifecycleRules::MAX_NAME_LENGTH
            ),
        );
        let _ = value;
    }
    for (value, field, label) in [
        (request.thickness, "thickness", "Thickness"),
        (
            request.outside_diameter,
            "outsideDiameter",
            "Outside diameter",
        ),
    ] {
        if let Some(value) = value
            && !(Decimal::ZERO..=InspectionLifecycleRules::MAX_MEASUREMENT)
                .contains(&decimal_of(value))
        {
            errors.insert(
                field.to_string(),
                format!("{label} must be a non-negative supported number."),
            );
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }

    let mut conn = pool.acquire().await?;
    let repair = repair_qualification(&mut conn, project.id, repair_id)
        .await?
        .ok_or_else(|| ApiError::not_found("The repair was not found in this project."))?;

    let mut job = QualificationJobInput {
        action_date: Some(request.action_date),
        process: clean(request.process.as_deref()),
        position: clean(request.position.as_deref()),
        base_material: clean(request.base_material.as_deref()),
        thickness: request.thickness.map(decimal_of),
        outside_diameter: request.outside_diameter.map(decimal_of),
        backing: clean(request.backing.as_deref()),
    };
    if request.use_joint_requirements {
        let required = joint_requirements(
            &mut conn,
            project.id,
            &repair.weld_map_drawing_no,
            &repair.joint_no,
        )
        .await?;
        // The caller's values win; the repair's frozen requirements fill the
        // blanks; the qualification completes only what BOTH left open. The
        // result must still MATCH the qualification — completion never hides
        // a mismatch.
        let stored = repair.job_requirements();
        job = QualificationRangeRules::complete(
            &QualificationJobInput {
                action_date: job.action_date,
                process: job.process.or(stored.process),
                position: job.position.or(stored.position),
                base_material: job.base_material.or(stored.base_material),
                thickness: job.thickness.or(stored.thickness),
                outside_diameter: job.outside_diameter.or(stored.outside_diameter),
                backing: job.backing.or(stored.backing),
            },
            &QualificationRangeInput {
                process: required.process.clone(),
                position: required.position.clone(),
                base_material: required.base_material.clone(),
                thickness_range: required.thickness.map(|value| value.to_string()),
                outside_diameter_range: required.outside_diameter.map(|value| value.to_string()),
                backing: required.backing.clone(),
                issued_date: None,
                valid_until: None,
                wps_status: None,
            },
        );
    }
    let gate = QualificationRangeRules::judgement(Some(&job), Some(&repair.to_range()));
    Ok(QualificationDto {
        repair_id: repair.repair_id,
        action_date: request.action_date,
        decision: decision_label(gate.decision).to_string(),
        rule_version: QualificationRangeRules::RULE_VERSION.to_string(),
        welder_id: repair.welder_id,
        wps_revision_id: repair.wps_revision_id,
        certificate_id: repair.certificate_id,
        certificate_issued_date: repair.cert_issued,
        certificate_valid_until: repair.cert_valid_until,
        wps_status: repair.wps_status,
        reasons: gate.reasons,
    })
}
