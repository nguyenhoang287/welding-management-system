use super::*;

fn evidence_covers_targets<'a>(
    targets: impl IntoIterator<Item = (&'a str, &'a str)>,
    evidence: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> bool {
    use std::collections::BTreeSet;
    fn keys<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> BTreeSet<(String, String)> {
        pairs
            .into_iter()
            .map(|(drawing, joint)| (drawing.to_lowercase(), joint.to_lowercase()))
            .collect()
    }

    let targets = keys(targets);
    !targets.is_empty() && targets == keys(evidence)
}

#[cfg(test)]
mod coverage_tests {
    use super::evidence_covers_targets;

    #[test]
    fn a_spool_needs_evidence_for_every_target_joint_and_no_other_joint() {
        let targets = [("D01", "J01"), ("D01", "J02")];
        assert!(!evidence_covers_targets(targets, [("D01", "J01")]));
        assert!(!evidence_covers_targets(
            targets,
            [("D01", "J01"), ("D02", "J02")]
        ));
        assert!(evidence_covers_targets(
            targets,
            [("d01", "j02"), ("d01", "j01")]
        ));
        assert!(!evidence_covers_targets([], []));
    }
}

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
         ORDER BY m.weld_map_drawing_no::text, m.joint_no::text, m.id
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

    let target_keys = targets
        .iter()
        .map(|(drawing, joint, _)| (drawing.as_str(), joint.as_str()));
    let evidence_keys = decisions
        .iter()
        .map(|((drawing, joint), ..)| (drawing.as_str(), joint.as_str()));
    if !evidence_covers_targets(target_keys, evidence_keys) {
        return Err(ApiError::rejected_by_rule(
            "QC evidence is required for every joint in the approval target.",
        ));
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
