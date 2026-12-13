use super::*;

// ------------------------------------------------------------ joint evidence

/// The evidence inputs one joint's summary is derived from: per-inspection
/// open-repair / pending-reexam / closed-repair counts (the same subqueries
/// the .NET `GetJointEvidence` runs), the weld map's required NDT methods, and
/// the open-hold count across the joint AND its spool. No production-stage
/// state is read here — the six-stage pipeline stays owned by its own rules.
pub(super) async fn joint_evidence(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<JointQcEvidence> {
    let rows = crate::db::query(
        "SELECT i.method, COALESCE(r.result, 'Pending') AS result,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND NOT EXISTS (SELECT 1 FROM qc_inspection ri WHERE ri.id = rp.reexam_inspection_id)
                ) AS open_repairs,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               LEFT JOIN qc_inspection_effective_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id
                                 AND COALESCE(rr.result, 'Pending') <> 'Accept')
                ) AS pending_reexams,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id AND rr.result = 'Accept')
                ) AS closed_repairs
         FROM qc_inspection i
         LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
         WHERE i.project_id = $1 AND i.weld_map_drawing_no = $2::citext
           AND i.joint_no = $3::citext
         ORDER BY i.id",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_all(&mut *executor)
    .await?;

    let mut inspections = Vec::with_capacity(rows.len());
    for row in rows {
        inspections.push(InspectionEvidenceInput {
            method: row.get("method"),
            result: row.get("result"),
            inspection_count: 1,
            open_repair_count: row.get("open_repairs"),
            pending_reexam_count: row.get("pending_reexams"),
            closed_repair_count: row.get("closed_repairs"),
        });
    }

    let required_methods =
        joint_required_methods(&mut *executor, project_id, drawing_no, joint_no).await?;
    let open_hold_count =
        joint_open_holds(&mut *executor, project_id, drawing_no, joint_no).await?;
    // LAM is a UT lamination check. The UT accept is the examination; the
    // customer's Lamination report document is the deliverable that proves it.
    // One round trip answers both halves of the rule.
    let lamination = crate::db::query(
        "SELECT
             EXISTS (
                 SELECT 1 FROM joint_ndt_requirement r
                 JOIN joint j ON j.id = r.joint_id
                 WHERE r.project_id = $1 AND j.weld_map_drawing_no = $2::citext
                   AND j.joint_no = $3::citext AND r.method = 'LAM'
                   AND NOT r.needs_review AND r.percent > 0
             ) AS required,
             EXISTS (
                 SELECT 1 FROM report_document_joint l
                 JOIN report_document d ON d.id = l.report_id
                 WHERE l.project_id = $1 AND l.weld_map_drawing_no = $2::citext
                   AND l.joint_no = $3::citext AND d.kind = 'Lamination'
                   AND d.report_no IS NOT NULL AND btrim(d.report_no) <> ''
             ) AS report_present",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_one(&mut *executor)
    .await?;
    Ok(JointQcEvidence {
        inspections,
        required_methods,
        open_hold_count,
        lamination_required: lamination.get("required"),
        lamination_report_present: lamination.get("report_present"),
    })
}

/// The same evidence inputs for MANY joints in four statements.
///
/// <para>An approval target can be a spool of fifty joints, and the per-joint
/// read costs five round trips inside one transaction. The targets travel as
/// two citext arrays and every query is a join against `unnest`, so the number
/// of round trips is constant instead of proportional to the spool. A joint
/// absent from a map simply has no rows for that input, exactly like the
/// single-joint read returning an empty list.</para>
pub(crate) async fn joint_evidence_batch(
    executor: &mut PgConnection,
    project_id: i64,
    targets: &[(String, String)],
) -> ApiResult<BTreeMap<(String, String), JointQcEvidence>> {
    let mut evidence: BTreeMap<(String, String), JointQcEvidence> = targets
        .iter()
        .map(|(drawing, joint)| ((drawing.clone(), joint.clone()), JointQcEvidence::default()))
        .collect();
    if targets.is_empty() {
        return Ok(evidence);
    }
    let drawings: Vec<&str> = targets
        .iter()
        .map(|(drawing, _)| drawing.as_str())
        .collect();
    let joints: Vec<&str> = targets.iter().map(|(_, joint)| joint.as_str()).collect();

    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         )
         SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no,
                i.method, COALESCE(r.result, 'Pending') AS result,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND NOT EXISTS (SELECT 1 FROM qc_inspection ri WHERE ri.id = rp.reexam_inspection_id)
                ) AS open_repairs,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               LEFT JOIN qc_inspection_effective_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id
                                 AND COALESCE(rr.result, 'Pending') <> 'Accept')
                ) AS pending_reexams,
                (SELECT count(*)::int FROM qc_repair rp
                 WHERE rp.result_id = r.id
                   AND EXISTS (SELECT 1 FROM qc_inspection ri
                               JOIN qc_inspection_result rr ON rr.inspection_id = ri.id
                               WHERE ri.id = rp.reexam_inspection_id AND rr.result = 'Accept')
                ) AS closed_repairs
         FROM target t
         JOIN qc_inspection i
           ON i.project_id = $1
          AND i.weld_map_drawing_no = t.drawing_no
          AND i.joint_no = t.joint_no
         LEFT JOIN qc_inspection_effective_result r ON r.id = i.result_inspection_id
         ORDER BY i.id",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        if let Some(entry) = evidence.get_mut(&key) {
            entry.inspections.push(InspectionEvidenceInput {
                method: row.get("method"),
                result: row.get("result"),
                inspection_count: 1,
                open_repair_count: row.get("open_repairs"),
                pending_reexam_count: row.get("pending_reexams"),
                closed_repair_count: row.get("closed_repairs"),
            });
        }
    }

    // Requirements go through the same pure rule as the single-joint read, so
    // an ambiguous legacy cell stays "to review" for every caller.
    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         )
         SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no,
                r.method, r.percent, r.needs_review
         FROM target t
         JOIN joint j
           ON j.project_id = $1
          AND j.weld_map_drawing_no = t.drawing_no
          AND j.joint_no = t.joint_no
         JOIN joint_ndt_requirement r ON r.joint_id = j.id AND r.project_id = $1
         ORDER BY r.method",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    let mut requirements: BTreeMap<(String, String), Vec<wms_core::quality::NdtRequirement>> =
        BTreeMap::new();
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        requirements
            .entry(key)
            .or_default()
            .push(wms_core::quality::NdtRequirement {
                method: row.get("method"),
                percent: row.get::<Option<Decimal>, _>("percent"),
                needs_review: row.get("needs_review"),
            });
    }
    for (key, entry) in evidence.iter_mut() {
        if let Some(found) = requirements.get(key) {
            entry.required_methods = wms_core::quality::required_methods(found);
        }
    }

    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         ),
         spool_of AS (
             SELECT t.drawing_no, t.joint_no,
                    (SELECT COALESCE(NULLIF(m.extra_json->>'SpoolCode', ''), m.piece_mark_no::text)
                     FROM weld_map_row m
                     WHERE m.project_id = $1
                       AND m.weld_map_drawing_no = t.drawing_no
                       AND m.joint_no = t.joint_no
                     ORDER BY m.id DESC LIMIT 1) AS spool_code
             FROM target t
         )
         SELECT s.drawing_no::text AS drawing_no, s.joint_no::text AS joint_no,
                (SELECT count(*)::int
                 FROM qc_hold_event h
                 LEFT JOIN qc_hold_event rel ON rel.hold_id = h.id AND rel.action = 'Release'
                 WHERE h.project_id = $1 AND h.action = 'Set' AND rel.id IS NULL
                   AND ((h.target_type = 'Joint'
                         AND h.weld_map_drawing_no = s.drawing_no
                         AND h.joint_no = s.joint_no)
                        OR (h.target_type = 'Spool'
                            AND s.spool_code IS NOT NULL
                            AND h.spool_code = s.spool_code::citext))) AS holds
         FROM spool_of s",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        if let Some(entry) = evidence.get_mut(&key) {
            entry.open_hold_count = row.get("holds");
        }
    }

    let rows = crate::db::query(
        "WITH target AS (
             SELECT * FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         )
         SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no,
                EXISTS (
                    SELECT 1 FROM joint_ndt_requirement r
                    JOIN joint j ON j.id = r.joint_id
                    WHERE r.project_id = $1
                      AND j.weld_map_drawing_no = t.drawing_no
                      AND j.joint_no = t.joint_no
                      AND r.method = 'LAM' AND NOT r.needs_review AND r.percent > 0
                ) AS required,
                EXISTS (
                    SELECT 1 FROM report_document_joint l
                    JOIN report_document d ON d.id = l.report_id
                    WHERE l.project_id = $1
                      AND l.weld_map_drawing_no = t.drawing_no
                      AND l.joint_no = t.joint_no
                      AND d.kind = 'Lamination'
                      AND d.report_no IS NOT NULL AND btrim(d.report_no) <> ''
                ) AS report_present
         FROM target t",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *executor)
    .await?;
    for row in rows {
        let key = (
            row.get::<String, _>("drawing_no"),
            row.get::<String, _>("joint_no"),
        );
        if let Some(entry) = evidence.get_mut(&key) {
            entry.lamination_required = row.get("required");
            entry.lamination_report_present = row.get("report_present");
        }
    }

    Ok(evidence)
}

/// The required NDT methods of one joint, read from the numeric projection
/// (`joint_ndt_requirement`) through the one pure rule in `wms-core` — the
/// same rule the Data Control grid and the Weld Summary use. An ambiguous
/// legacy cell is "to review", never "required with an unknown extent"; the
/// summary treats an empty required list as NOT complete (an empty checklist
/// is not evidence that nothing was required).
pub(super) async fn joint_required_methods(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<Vec<String>> {
    let requirements =
        crate::qc_requirements::load(&mut *executor, project_id, drawing_no, joint_no).await?;
    Ok(wms_core::quality::required_methods(&requirements))
}

pub(super) fn summary_dto(
    drawing: &str,
    joint: &str,
    summary: wms_core::quality::JointQcSummary,
) -> ApiResult<JointQcSummaryDto> {
    let mut methods = Vec::with_capacity(summary.methods.len());
    for method in summary.methods {
        let label = method_of_db(&method.method).ok_or_else(|| {
            ApiError::new_internal("A summary method is outside the evidence catalogue.")
        })?;
        methods.push(MethodSummaryDto {
            method: label,
            required: method.required,
            complete: method.complete,
            pending: method.pending,
        });
    }
    Ok(JointQcSummaryDto {
        weld_map_drawing_no: drawing.to_string(),
        joint_no: joint.to_string(),
        complete: summary.complete,
        has_unresolved_reject_or_repair: summary.has_unresolved_reject_or_repair,
        has_hold: summary.has_hold,
        open_hold_count: summary.open_hold_count,
        methods,
    })
}
