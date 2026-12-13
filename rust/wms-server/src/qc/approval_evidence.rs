use super::*;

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
                i.request_date, i.request_no, COALESCE(r.amended_coverage, i.coverage_percent) AS coverage_percent,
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
         LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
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
pub(super) async fn evidence_rows_for_targets(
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
                i.request_date, i.request_no, COALESCE(r.amended_coverage, i.coverage_percent) AS coverage_percent,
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
         LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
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
pub(super) async fn map_evidence_rows(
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
pub(super) fn evidence_dto(row: &serde_json::Value) -> Option<JobApprovalEvidenceDto> {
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

pub(super) fn to_job_dto(row: &JobRow) -> JobApprovalDto {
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
