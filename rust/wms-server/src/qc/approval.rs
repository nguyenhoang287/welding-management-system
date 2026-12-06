use super::*;

fn map_job(row: crate::db::PgRow) -> JobRow {
    JobRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        job_no: row.get("job_no"),
        target_type: row.get("target_type"),
        spool_code: row.get("spool_code"),
        weld_map_drawing_no: row.get("weld_map_drawing_no"),
        joint_no: row.get("joint_no"),
        note: row.get("note"),
        status: row.get("status"),
        prepared_by: row.get("prepared_by"),
        prepared_by_name: row.get("prepared_by_name"),
        prepared_at: row.get("prepared_at"),
        approved_by: row.get("approved_by"),
        approved_by_name: row.get("approved_by_name"),
        approved_at: row.get("approved_at"),
        decision_note: row.get("decision_note"),
        rule_version: row.get("rule_version"),
        snapshot_json: row.get("snapshot_json"),
    }
}

pub(crate) async fn read_job(
    executor: &mut PgConnection,
    project_id: i64,
    id: i64,
) -> ApiResult<JobRow> {
    crate::db::query(&format!(
        "SELECT {JOB_SELECT} WHERE j.project_id = $1 AND j.id = $2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut *executor)
    .await?
    .map(map_job)
    .ok_or_else(|| ApiError::not_found("The QC job approval was not found."))
}

/// The joints one approval target covers. `Joint` names one natural key;
/// `Spool` covers every joint whose `extra_json.SpoolCode` (or piece mark)
/// matches — the same join interpretation the .NET target list applies. One
/// statement for both shapes so every parameter is bound exactly once.
async fn approval_targets(
    executor: &mut PgConnection,
    project_id: i64,
    target_type: &str,
    spool_code: Option<&str>,
    drawing_no: Option<&str>,
    joint_no: Option<&str>,
) -> ApiResult<Vec<(String, String, Option<String>)>> {
    let rows = crate::db::query(
        "SELECT DISTINCT m.weld_map_drawing_no, m.joint_no,
                COALESCE(NULLIF(m.extra_json->>'SpoolCode',''), m.piece_mark_no::text) AS spool_code
         FROM weld_map_row m
         WHERE m.project_id = $1
           AND (($5 = 'Joint' AND m.weld_map_drawing_no = $2::citext AND m.joint_no = $3::citext)
             OR ($5 = 'Spool' AND COALESCE(NULLIF(m.extra_json->>'SpoolCode',''), m.piece_mark_no::text) = $4::citext))
         ORDER BY m.weld_map_drawing_no, m.joint_no",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(spool_code)
    .bind(target_type)
    .fetch_all(&mut *executor)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.get("weld_map_drawing_no"),
                row.get("joint_no"),
                row.get("spool_code"),
            )
        })
        .collect())
}

/// Lock the target joints FOR UPDATE and confirm the map still carries every
/// one of them. DISTINCT cannot sit below FOR UPDATE, so identity is compared
/// after the lock — `LockJointsForApproval`. The weld-map rows are locked
/// before any QC row in a job decision: one lock order, so an approval and a
/// result write can never deadlock against each other.
async fn lock_joints_for_approval(
    executor: &mut PgConnection,
    project_id: i64,
    targets: &[(String, String, Option<String>)],
) -> ApiResult<bool> {
    if targets.is_empty() {
        return Ok(false);
    }
    let mut wanted: Vec<(String, String)> = Vec::new();
    for (drawing, joint, _) in targets {
        let key = (drawing.trim().to_uppercase(), joint.trim().to_uppercase());
        if !wanted.contains(&key) {
            wanted.push(key);
        }
    }
    let drawings: Vec<&str> = wanted.iter().map(|(drawing, _)| drawing.as_str()).collect();
    let joints: Vec<&str> = wanted.iter().map(|(_, joint)| joint.as_str()).collect();
    let locked = crate::db::query(
        "SELECT m.weld_map_drawing_no::text AS drawing_no, m.joint_no::text AS joint_no
         FROM weld_map_row m
         JOIN unnest($2::citext[], $3::citext[]) AS w(weld_map_drawing_no, joint_no)
           ON m.weld_map_drawing_no = w.weld_map_drawing_no AND m.joint_no = w.joint_no
         WHERE m.project_id = $1
         ORDER BY m.weld_map_drawing_no::text, m.joint_no::text
         FOR UPDATE OF m",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    let locked_keys: Vec<(String, String)> = locked
        .into_iter()
        .map(|row| {
            (
                row.get::<Option<String>, _>("drawing_no")
                    .unwrap_or_default()
                    .to_uppercase(),
                row.get::<Option<String>, _>("joint_no")
                    .unwrap_or_default()
                    .to_uppercase(),
            )
        })
        .collect();
    Ok(wanted
        .iter()
        .all(|key| locked_keys.iter().any(|locked| locked == key)))
}

pub(crate) struct EvidenceQuery<'a> {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub drawing_no: Option<&'a str>,
    pub joint_no: Option<&'a str>,
    pub method: Option<&'a str>,
    pub result: Option<&'a str>,
}

pub(crate) async fn evidence_rows(
    executor: &mut PgConnection,
    project_id: i64,
    query: EvidenceQuery<'_>,
) -> ApiResult<Vec<(EvidenceRow, JointQcSummaryDto, String)>> {
    let EvidenceQuery {
        from,
        to,
        drawing_no,
        joint_no,
        method,
        result,
    } = query;
    let rows = crate::db::query(
        "SELECT i.request_id, i.weld_map_drawing_no, i.joint_no, i.method,
                i.request_date, i.request_no, i.coverage_percent,
                COALESCE(r.result, 'Pending') AS result, r.inspection_date, r.report_no,
                r.acceptance_standard, r.acceptance_clause,
                COALESCE(r.inspector, i.inspector) AS inspector,
                (SELECT count(*)::int FROM qc_inspection_defect d
                 WHERE d.result_id = r.id) AS defect_count,
                (SELECT sum(d.length) FROM qc_inspection_defect d
                 WHERE d.result_id = r.id) AS defect_length,
                (SELECT d.unit FROM qc_inspection_defect d
                 WHERE d.result_id = r.id AND d.length IS NOT NULL LIMIT 1) AS defect_unit,
                rp.id AS repair_id, rp.welder_id, w.name AS welder_name,
                rp.wps_revision_id, wd.wps_no, rp.certificate_id
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         LEFT JOIN qc_repair rp ON rp.result_id = r.id
         LEFT JOIN welder w ON w.id = rp.welder_id
         LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id
         LEFT JOIN wps_document wd ON wd.id = rev.wps_document_id
         WHERE i.project_id = $1
           AND ($2::date IS NULL OR COALESCE(r.inspection_date, i.request_date) >= $2)
           AND ($3::date IS NULL OR COALESCE(r.inspection_date, i.request_date) <= $3)
           AND ($4::citext IS NULL OR i.weld_map_drawing_no = $4::citext)
           AND ($5::citext IS NULL OR i.joint_no = $5::citext)
           AND ($6::text IS NULL OR i.method = $6)
           AND ($7::text IS NULL OR COALESCE(r.result, 'Pending') = $7)
         ORDER BY COALESCE(r.inspection_date, i.request_date), i.id",
    )
    .bind(project_id)
    .bind(from)
    .bind(to)
    .bind(drawing_no)
    .bind(joint_no)
    .bind(method)
    .bind(result)
    .fetch_all(&mut *executor)
    .await?;

    map_evidence_rows(executor, project_id, rows).await
}

/// The evidence rows one approval target covers, read in ONE statement. The
/// decision used to call the single-joint read for every joint of a spool: a
/// 50-joint spool paid 50 evidence queries plus 50 summary queries inside one
/// transaction. The targets travel as two arrays and the filter is an EXISTS
/// over `unnest`, so the number of round trips no longer grows with the spool.
async fn evidence_rows_for_targets(
    executor: &mut PgConnection,
    project_id: i64,
    targets: &[(String, String, Option<String>)],
) -> ApiResult<Vec<(EvidenceRow, JointQcSummaryDto, String)>> {
    let drawings: Vec<&str> = targets
        .iter()
        .map(|(drawing, _, _)| drawing.as_str())
        .collect();
    let joints: Vec<&str> = targets.iter().map(|(_, joint, _)| joint.as_str()).collect();
    let rows = crate::db::query(
        "SELECT i.request_id, i.weld_map_drawing_no, i.joint_no, i.method,
                i.request_date, i.request_no, i.coverage_percent,
                COALESCE(r.result, 'Pending') AS result, r.inspection_date, r.report_no,
                r.acceptance_standard, r.acceptance_clause,
                COALESCE(r.inspector, i.inspector) AS inspector,
                (SELECT count(*)::int FROM qc_inspection_defect d
                 WHERE d.result_id = r.id) AS defect_count,
                (SELECT sum(d.length) FROM qc_inspection_defect d
                 WHERE d.result_id = r.id) AS defect_length,
                (SELECT d.unit FROM qc_inspection_defect d
                 WHERE d.result_id = r.id AND d.length IS NOT NULL LIMIT 1) AS defect_unit,
                rp.id AS repair_id, rp.welder_id, w.name AS welder_name,
                rp.wps_revision_id, wd.wps_no, rp.certificate_id
         FROM qc_inspection i
         LEFT JOIN qc_inspection_result r ON r.id = i.result_inspection_id
         LEFT JOIN qc_repair rp ON rp.result_id = r.id
         LEFT JOIN welder w ON w.id = rp.welder_id
         LEFT JOIN wps_revision rev ON rev.id = rp.wps_revision_id
         LEFT JOIN wps_document wd ON wd.id = rev.wps_document_id
         WHERE i.project_id = $1
           AND EXISTS (
               SELECT 1 FROM unnest($2::citext[], $3::citext[]) AS target(drawing_no, joint_no)
               WHERE i.weld_map_drawing_no = target.drawing_no
                 AND i.joint_no = target.joint_no)
         ORDER BY COALESCE(r.inspection_date, i.request_date), i.id",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    map_evidence_rows(executor, project_id, rows).await
}

/// Shared mapper for the one-joint and many-joint evidence reads. The summary
/// and the repair qualification stay cached per joint/repair, so a joint with
/// ten attempts still pays one summary read and one qualification read.
async fn map_evidence_rows(
    executor: &mut PgConnection,
    project_id: i64,
    rows: Vec<crate::db::PgRow>,
) -> ApiResult<Vec<(EvidenceRow, JointQcSummaryDto, String)>> {
    let mut summaries: BTreeMap<(String, String), JointQcSummaryDto> = BTreeMap::new();
    let mut decisions: BTreeMap<i64, String> = BTreeMap::new();
    let mut evidence = Vec::with_capacity(rows.len());
    // Every distinct joint this page touches, read once: the spool approval
    // used to pay five round trips per joint here.
    let targets: Vec<(String, String)> = {
        let mut seen: BTreeMap<(String, String), ()> = BTreeMap::new();
        for row in &rows {
            let drawing: String = row.get("weld_map_drawing_no");
            let joint: String = row.get("joint_no");
            seen.entry((drawing, joint)).or_insert(());
        }
        seen.into_keys().collect()
    };
    let mut joint_inputs = joint_evidence_batch(&mut *executor, project_id, &targets).await?;
    for row in rows {
        let drawing: String = row.get("weld_map_drawing_no");
        let joint: String = row.get("joint_no");
        let key = (drawing.clone(), joint.clone());
        let summary = match summaries.get(&key) {
            Some(existing) => existing.clone(),
            None => {
                let inputs = joint_inputs.entry(key.clone()).or_default();
                let derived = InspectionLifecycleRules::summarize(Some(inputs));
                let dto = summary_dto(&drawing, &joint, derived)?;
                summaries.insert(key, dto.clone());
                dto
            }
        };
        let repair_id: Option<i64> = row.get("repair_id");
        let decision = match repair_id {
            Some(repair_id) => match decisions.get(&repair_id) {
                Some(cached) => cached.clone(),
                None => {
                    let label = match super::repair::repair_qualification(
                        &mut *executor,
                        project_id,
                        repair_id,
                    )
                    .await?
                    {
                        Some(repair) => decision_label(
                            QualificationRangeRules::judgement(
                                Some(&repair.job_requirements()),
                                Some(&repair.to_range()),
                            )
                            .decision,
                        ),
                        None => decision_label(QualificationDecision::NotJudged),
                    };
                    decisions.insert(repair_id, label.to_string());
                    label.to_string()
                }
            },
            None => decision_label(QualificationDecision::NotJudged).to_string(),
        };
        let report = EvidenceRow {
            request_id: row.get("request_id"),
            weld_map_drawing_no: drawing,
            joint_no: joint,
            method: row.get("method"),
            request_date: row.get("request_date"),
            request_no: row.get("request_no"),
            coverage_percent: row.get("coverage_percent"),
            result: row.get("result"),
            inspection_date: row.get("inspection_date"),
            report_no: row.get("report_no"),
            acceptance_standard: row.get("acceptance_standard"),
            acceptance_clause: row.get("acceptance_clause"),
            inspector: row.get("inspector"),
            defect_count: row.get("defect_count"),
            total_defect_length: row.get("defect_length"),
            defect_unit: row.get("defect_unit"),
            repair_id,
            welder_id: row.get("welder_id"),
            welder_name: row.get("welder_name"),
            wps_revision_id: row.get("wps_revision_id"),
            wps_no: row.get("wps_no"),
            certificate_id: row.get("certificate_id"),
        };
        evidence.push((report, summary, decision));
    }
    Ok(evidence)
}

/// The approval snapshot a job reads back: joints with their frozen summary
/// and their embedded evidence. Written shape: a JSON array, each joint
/// carrying its `evidence` — what `DecideJobApproval` stores and what the
/// 0019 database guard requires (a non-empty array for an approval). A
/// top-level `evidence` block keyed by joint is tolerated for reads, the way
/// `QcControlService.ToDto` tolerates it.
pub(crate) fn snapshot_of_job(row: &JobRow) -> Vec<JobApprovalSnapshotJointDto> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&row.snapshot_json) else {
        // A historical snapshot must remain readable as a record even if a
        // hand-edited row cannot be decoded — the same tolerance
        // `QcControlService.ToDto` shows on JsonException.
        return Vec::new();
    };
    let (joints, shared_evidence) = match &value {
        serde_json::Value::Array(joints) => (joints.as_slice(), None),
        serde_json::Value::Object(root) => {
            let joints = root.get("joints").and_then(serde_json::Value::as_array);
            let evidence = root.get("evidence").and_then(serde_json::Value::as_array);
            match joints {
                Some(joints) => (joints.as_slice(), evidence),
                None => return Vec::new(),
            }
        }
        _ => return Vec::new(),
    };

    joints
        .iter()
        .filter_map(|joint| {
            let drawing = joint.get("weldMapDrawingNo")?.as_str()?.to_string();
            let joint_no = joint.get("jointNo")?.as_str()?.to_string();
            let methods = joint
                .get("methods")
                .and_then(serde_json::Value::as_array)
                .map(|methods| {
                    methods
                        .iter()
                        // Same tolerance as the evidence rows: a snapshot
                        // line whose method string the catalogue does not
                        // know (a hand-edited row) is skipped, never typed
                        // into something it is not.
                        .filter_map(|method| {
                            let label = method_of_db(method.get("method")?.as_str()?)?;
                            Some(MethodSummaryDto {
                                method: label,
                                required: method
                                    .get("required")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false),
                                complete: method
                                    .get("complete")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false),
                                pending: method
                                    .get("pending")
                                    .and_then(serde_json::Value::as_bool)
                                    .unwrap_or(false),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            // Evidence may be embedded in the joint (the shape this server
            // writes) or carried once at the top level (a shape the client
            // readers accept); either way the rows match the joint key.
            let evidence = joint
                .get("evidence")
                .and_then(serde_json::Value::as_array)
                .map(|rows| rows.as_slice())
                .or(shared_evidence.map(Vec::as_slice))
                .unwrap_or(&[])
                .iter()
                .filter(|evidence| {
                    let same = |key: &str, expected: &str| {
                        evidence
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|value| value.eq_ignore_ascii_case(expected))
                    };
                    same("weldMapDrawingNo", &drawing) && same("jointNo", &joint_no)
                })
                .filter_map(evidence_dto)
                .collect();
            Some(JobApprovalSnapshotJointDto {
                weld_map_drawing_no: drawing,
                joint_no,
                spool_code: joint
                    .get("spoolCode")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                complete: joint
                    .get("complete")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                has_unresolved_reject_or_repair: joint
                    .get("hasUnresolvedRejectOrRepair")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                open_hold_count: joint
                    .get("openHoldCount")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or_default() as i32,
                methods,
                evidence,
            })
        })
        .collect()
}

/// One frozen evidence row out of the snapshot document. A row whose method
/// or result is outside the catalogue cannot be typed — skipped with a log
/// line rather than failing the whole read, because a historical snapshot is
/// a record first and a typed DTO second.
fn evidence_dto(row: &serde_json::Value) -> Option<JobApprovalEvidenceDto> {
    let text = |key: &str| -> Option<String> {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let date = |key: &str| -> Option<NaiveDate> {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
    };
    let number = |key: &str| -> Option<f64> {
        row.get(key)
            .and_then(serde_json::Value::as_f64)
            .or_else(|| {
                row.get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| value.parse().ok())
            })
    };
    let decimal = |key: &str| -> Option<Decimal> {
        row.get(key).and_then(|value| match value {
            serde_json::Value::Number(number) => number.to_string().parse().ok(),
            serde_json::Value::String(text) => text.parse().ok(),
            _ => None,
        })
    };
    let integer = |key: &str| -> Option<i64> {
        row.get(key)
            .and_then(serde_json::Value::as_i64)
            .or_else(|| {
                row.get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| value.parse().ok())
            })
    };
    let method = text("method").and_then(|value| method_of_db(&value))?;
    let result = text("result").and_then(|value| result_of_db(&value))?;
    Some(JobApprovalEvidenceDto {
        request_id: text("requestId").unwrap_or_default(),
        method,
        request_date: date("requestDate")?,
        result,
        request_no: text("requestNo"),
        coverage_percent: decimal("coveragePercent"),
        inspection_date: date("inspectionDate"),
        report_no: text("reportNo"),
        acceptance_standard: text("acceptanceStandard"),
        acceptance_clause: text("acceptanceClause"),
        inspector: text("inspector"),
        defect_count: integer("defectCount").unwrap_or_default() as i32,
        total_defect_length: number("totalDefectLength"),
        defect_unit: text("defectUnit"),
        qualification_decision: text("qualificationDecision")
            .unwrap_or_else(|| decision_label(QualificationDecision::NotJudged).to_string()),
        qualification_rule_version: text("qualificationRuleVersion")
            .unwrap_or_else(|| QualificationRangeRules::RULE_VERSION.to_string()),
        repair_id: integer("repairId"),
        welder_id: integer("welderId"),
        welder_name: text("welderName"),
        wps_revision_id: integer("wpsRevisionId"),
        wps_no: text("wpsNo"),
        certificate_id: integer("certificateId"),
    })
}

fn to_job_dto(row: &JobRow) -> JobApprovalDto {
    JobApprovalDto {
        id: row.id,
        project_id: row.project_id,
        job_no: row.job_no.clone(),
        target_type: row.target_type.clone(),
        spool_code: row.spool_code.clone(),
        weld_map_drawing_no: row.weld_map_drawing_no.clone(),
        joint_no: row.joint_no.clone(),
        note: row.note.clone(),
        status: row.status.clone(),
        prepared_by: row.prepared_by,
        prepared_by_name: row.prepared_by_name.clone(),
        prepared_at: row.prepared_at,
        approved_by: row.approved_by,
        approved_by_name: row.approved_by_name.clone(),
        approved_at: row.approved_at,
        decision_note: row.decision_note.clone(),
        rule_version: row.rule_version.clone(),
        snapshot: snapshot_of_job(row),
    }
}

/// Prepare a joint/spool QC job for another approver (`quality.edit`, 201 on
/// commit). No snapshot is written here — the snapshot is frozen at the
/// DECISION, after the live evidence is re-checked under lock, so what was
/// approved is what was true when it was approved.
pub async fn prepare_job(
    pool: &PgPool,
    project: &ProjectRef,
    request: &CreateJobApprovalRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JobApprovalDto> {
    gate_edit(user, map, project)?;
    let input = JobApprovalInput {
        target_type: Some(request.target_type.clone()),
        spool_code: request.spool_code.clone(),
        weld_map_drawing_no: request.weld_map_drawing_no.clone(),
        joint_no: request.joint_no.clone(),
        note: request.note.clone(),
        prepared_by: Some(user.id),
        approved_by: None,
    };
    let errors = JobApprovalRules::validate(Some(&input));
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let drawing = clean(request.weld_map_drawing_no.as_deref());
    let joint = clean(request.joint_no.as_deref());
    let spool = clean(request.spool_code.as_deref());

    let mut tx = pool.begin().await?;
    let targets = approval_targets(
        &mut *tx,
        project.id,
        &request.target_type,
        spool.as_deref(),
        drawing.as_deref(),
        joint.as_deref(),
    )
    .await?;
    if targets.is_empty() {
        return Err(ApiError::not_found(
            "The target contains no weld-map joints.",
        ));
    }
    if !lock_joints_for_approval(&mut *tx, project.id, &targets).await? {
        return Err(ApiError::rejected_by_rule(
            "The QC job target changed before preparation.",
        ));
    }
    let inserted = crate::db::query(
        "INSERT INTO qc_job_approval (job_no, project_id, target_type, spool_code,
                weld_map_drawing_no, joint_no, note, prepared_by)
         VALUES ($1, $2, $3, $4::citext, $5::citext, $6::citext, $7, $8)
         RETURNING id",
    )
    .bind(new_job_no())
    .bind(project.id)
    .bind(&request.target_type)
    .bind(&spool)
    .bind(&drawing)
    .bind(&joint)
    .bind(clean(request.note.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        if let crate::db::Error::Database(ref database_error) = error
            && database_error.is_unique_violation()
        {
            return ApiError::unique_violation(
                Some("jobNo"),
                "A QC job with the same number already exists.",
            );
        }
        ApiError::from(error)
    })?;
    let id: i64 = inserted.get("id");
    let after = read_job(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_job_approval",
            action: "Prepared",
            before: None,
            after: job_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(to_job_dto(&after))
}

/// Read a prepared/approved QC job with its snapshot (`quality.view`). A
/// prepared job reads an empty snapshot — freezing happens at the decision.
pub async fn get_job(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JobApprovalDto> {
    gate_view(user, map, project)?;
    let mut conn = pool.acquire().await?;
    let job = read_job(&mut conn, project.id, id).await?;
    Ok(to_job_dto(&job))
}

pub async fn decide_job(
    pool: &PgPool,
    project: &ProjectRef,
    id: i64,
    request: &ApproveJobRequest,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<JobApprovalDto> {
    gate_approve(user, map, project)?;
    let Some(note) = clean(Some(request.note.as_str())) else {
        return Err(ApiError::invalid("note", "A decision note is required."));
    };

    let mut tx = pool.begin().await?;
    let job = crate::db::query(&format!(
        "SELECT {JOB_SELECT} WHERE j.project_id = $1 AND j.id = $2 FOR UPDATE OF j"
    ))
    .bind(project.id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .map(map_job)
    .ok_or_else(|| ApiError::not_found("The QC job approval was not found."))?;
    if job.status != "Prepared" {
        return Err(ApiError::rejected_by_rule(
            "This QC job has already been decided.",
        ));
    }
    if job.prepared_by == user.id {
        return Err(ApiError::rejected_by_rule(
            "The person who prepared the QC job cannot decide it.",
        ));
    }

    let targets = approval_targets(
        &mut *tx,
        project.id,
        &job.target_type,
        job.spool_code.as_deref(),
        job.weld_map_drawing_no.as_deref(),
        job.joint_no.as_deref(),
    )
    .await?;
    if !lock_joints_for_approval(&mut *tx, project.id, &targets).await? {
        return Err(ApiError::rejected_by_rule(
            "The QC job target contains no weld-map joints or changed before approval.",
        ));
    }

    // The live evidence, re-read under the locks: one report per joint the
    // target covers, each with its derived summary and qualification labels.
    // One read for every joint the target covers. The per-joint loop that used
    // to be here paid 2N queries for an N-joint spool inside the decision
    // transaction; the target list is already known and travels as two arrays.
    let evidence = evidence_rows_for_targets(&mut *tx, project.id, &targets).await?;

    // Per-joint picture the .NET decision builds, in evidence order: the
    // joint summary is shared by every row of the joint, and the methods
    // list carries one line PER ROW (a joint with two RT attempts shows two
    // lines). A target joint without evidence is absent — it simply cannot
    // be approved, and the gate below says so.
    let mut decisions: Vec<QcDecisionRow> = Vec::new();
    for (row, summary, _) in &evidence {
        let key = (row.weld_map_drawing_no.clone(), row.joint_no.clone());
        let line = (
            row.method.clone(),
            summary.complete,
            row.result == InspectionResults::PENDING,
        );
        if let Some(existing) = decisions
            .iter_mut()
            .find(|(entry, _, _, _, _, _)| *entry == key)
        {
            existing.5.push(line);
        } else {
            let spool = targets
                .iter()
                .find(|(drawing, joint, _)| {
                    drawing.eq_ignore_ascii_case(&key.0) && joint.eq_ignore_ascii_case(&key.1)
                })
                .and_then(|(_, _, spool)| spool.clone());
            decisions.push((
                key,
                spool,
                summary.complete,
                summary.has_unresolved_reject_or_repair,
                summary.open_hold_count,
                vec![line],
            ));
        }
    }

    let mut target_inputs = Vec::new();
    for ((drawing, joint), spool, complete, has_unresolved, open_hold_count, methods) in &decisions
    {
        let methods: Vec<wms_core::quality::QcMethodSummary> = methods
            .iter()
            .map(
                |(method, complete, pending)| wms_core::quality::QcMethodSummary {
                    method: method.clone(),
                    required: true,
                    complete: *complete,
                    pending: *pending,
                },
            )
            .collect();
        target_inputs.push(wms_core::quality::JobApprovalTargetInput {
            weld_map_drawing_no: drawing.clone(),
            joint_no: joint.clone(),
            spool_code: spool.clone(),
            summary: wms_core::quality::JointQcSummary {
                complete: *complete,
                has_unresolved_reject_or_repair: *has_unresolved,
                has_hold: *open_hold_count > 0,
                open_hold_count: *open_hold_count,
                methods,
            },
        });
    }

    let decision_input = JobApprovalInput {
        target_type: Some(job.target_type.clone()),
        spool_code: job.spool_code.clone(),
        weld_map_drawing_no: job.weld_map_drawing_no.clone(),
        joint_no: job.joint_no.clone(),
        note: job.note.clone(),
        prepared_by: Some(job.prepared_by),
        approved_by: Some(user.id),
    };
    let validation_errors: Vec<String> = JobApprovalRules::validate(Some(&decision_input))
        .into_values()
        .collect();
    let decision =
        JobApprovalRules::decide(&decision_input, &target_inputs, Some(&validation_errors));
    if !decision.can_approve {
        return Err(ApiError::rejected_by_rule(decision.blockers.join(" ")));
    }
    if decision.snapshot.is_empty() || evidence.is_empty() {
        return Err(ApiError::rejected_by_rule(
            "The target has no QC evidence to approve.",
        ));
    }

    // Freeze the snapshot: joints with embedded evidence, camelCase keys,
    // nulls omitted — the shape `snapshot_of_job` reads back and the shape
    // the reports render from, forever, exactly as it stood here.
    let mut snapshot_value = Vec::with_capacity(decisions.len());
    for ((drawing, joint), spool, complete, has_unresolved, open_hold_count, methods) in &decisions
    {
        let evidence_json: Vec<serde_json::Value> = evidence
            .iter()
            .filter(|(row, _, _)| {
                row.weld_map_drawing_no.eq_ignore_ascii_case(drawing)
                    && row.joint_no.eq_ignore_ascii_case(joint)
            })
            .map(|(row, _, decision)| evidence_json(row, decision))
            .collect();
        let mut object = serde_json::Map::new();
        object.insert(
            "weldMapDrawingNo".into(),
            serde_json::Value::String(drawing.clone()),
        );
        object.insert("jointNo".into(), serde_json::Value::String(joint.clone()));
        if let Some(spool) = spool {
            object.insert("spoolCode".into(), serde_json::Value::String(spool.clone()));
        }
        object.insert("complete".into(), serde_json::Value::Bool(*complete));
        object.insert(
            "hasUnresolvedRejectOrRepair".into(),
            serde_json::Value::Bool(*has_unresolved),
        );
        object.insert(
            "openHoldCount".into(),
            serde_json::Value::Number((*open_hold_count).into()),
        );
        object.insert(
            "methods".into(),
            serde_json::Value::Array(
                methods
                    .iter()
                    .map(|(method, complete, pending)| {
                        serde_json::json!({
                            "method": method,
                            "required": true,
                            "complete": complete,
                            "pending": pending,
                        })
                    })
                    .collect(),
            ),
        );
        object.insert("evidence".into(), serde_json::Value::Array(evidence_json));
        snapshot_value.push(serde_json::Value::Object(object));
    }

    let affected = crate::db::query(
        "UPDATE qc_job_approval SET status = 'Approved', decision_note = $1,
                approved_by = $2, approved_at = now(), rule_version = $3,
                snapshot_json = $4::jsonb
         WHERE project_id = $5 AND id = $6 AND status = 'Prepared'",
    )
    .bind(&note)
    .bind(user.id)
    .bind(JobApprovalRules::RULE_VERSION)
    .bind(serde_json::Value::Array(snapshot_value))
    .bind(project.id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if affected.rows_affected() != 1 {
        return Err(ApiError::rejected_by_rule(
            "This QC job has already been decided.",
        ));
    }
    let after = read_job(&mut *tx, project.id, id).await?;
    let operation_id = crate::materials::new_operation_id();
    audit(
        &mut tx,
        AuditWrite {
            org_id: project.org_id,
            actor_id: user.id,
            operation_id: &operation_id,
            entity: "qc_job_approval",
            action: "Approved",
            before: Some(job_document(&job)),
            after: job_document(&after),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(to_job_dto(&after))
}

/// One frozen evidence row, in the camelCase snapshot shape with nulls
/// omitted — the same field set `JsonIgnoreCondition.WhenWritingNull` wrote
/// on the .NET side, so the two servers' snapshots decode identically.
pub(crate) fn evidence_json(row: &EvidenceRow, decision: &str) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    let mut insert = |key: &str, value: serde_json::Value| {
        if !value.is_null() {
            object.insert(key.to_string(), value);
        }
    };
    insert(
        "requestId",
        serde_json::Value::String(row.request_id.clone()),
    );
    // The snapshot reader groups evidence by joint. Without these two keys the
    // frozen rows are filtered out on read and a valid job appears to have no
    // evidence at all.
    insert(
        "weldMapDrawingNo",
        serde_json::Value::String(row.weld_map_drawing_no.clone()),
    );
    insert("jointNo", serde_json::Value::String(row.joint_no.clone()));
    insert("method", serde_json::Value::String(row.method.clone()));
    insert(
        "requestDate",
        serde_json::Value::String(row.request_date.to_string()),
    );
    insert("result", serde_json::Value::String(row.result.clone()));
    insert(
        "requestNo",
        row.request_no
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "coveragePercent",
        row.coverage_percent
            .map(json_number)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "inspectionDate",
        row.inspection_date
            .map(|value| serde_json::Value::String(value.to_string()))
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "reportNo",
        row.report_no
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "acceptanceStandard",
        row.acceptance_standard
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "acceptanceClause",
        row.acceptance_clause
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "inspector",
        row.inspector
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "defectCount",
        serde_json::Value::Number(row.defect_count.into()),
    );
    insert(
        "totalDefectLength",
        row.total_defect_length
            .map(json_number)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "defectUnit",
        row.defect_unit
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "qualificationDecision",
        serde_json::Value::String(decision.to_string()),
    );
    insert(
        "qualificationRuleVersion",
        serde_json::Value::String(QualificationRangeRules::RULE_VERSION.to_string()),
    );
    insert(
        "repairId",
        row.repair_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "welderId",
        row.welder_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "welderName",
        row.welder_name
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "wpsRevisionId",
        row.wps_revision_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "wpsNo",
        row.wps_no
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    insert(
        "certificateId",
        row.certificate_id
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null),
    );
    serde_json::Value::Object(object)
}
