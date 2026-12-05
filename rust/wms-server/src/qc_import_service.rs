//! All-or-nothing QC workbook import.
//!
//! <para>Parsing lives in `wms-core`; this module only writes facts. The whole
//! file is one transaction, and the pre-check compares attempt/report KEYS
//! against the store exactly like the 0020 unique indexes do — raw text
//! comparison would let "RT-1" and " rt-1 " through to a 500.</para>

use serde_json::json;

use crate::db::{PgConnection, PgPool, Row};
use crate::error::{ApiError, ApiResult};
use wms_core::imports::qc_import::{QcImportParseResult, QcImportRequest};
use wms_core::quality::{InspectionLifecycleRules, InspectionResults};

fn issues_to_rows(issues: Vec<(usize, String)>) -> std::collections::BTreeMap<String, String> {
    issues
        .into_iter()
        .map(|(row, message)| (row.to_string(), message))
        .collect()
}

async fn precheck(
    tx: &mut PgConnection,
    project_id: i64,
    parsed: &QcImportParseResult,
) -> ApiResult<Vec<(usize, String)>> {
    let mut issues = Vec::new();
    let mut attempts = std::collections::BTreeMap::new();
    for row in &parsed.requests {
        let drawing = row.weld_map_drawing_no.trim();
        let joint = row.joint_no.trim();
        let key = InspectionLifecycleRules::attempt_key(
            Some(drawing),
            Some(joint),
            Some(&row.method),
            row.request_date,
        );
        if attempts.insert(key.clone(), row.source_row).is_some() {
            issues.push((
                row.source_row,
                format!(
                    "This exact inspection attempt is duplicated in the file (also row {}).",
                    attempts[&key]
                ),
            ));
        }
    }
    // The contract's all-or-nothing rule covers a joint the weld map does not
    // carry: the template's own example row is deliberately WM-EXAMPLE/J-1, and
    // uploading it unchanged must be refused instead of creating evidence for a
    // joint no screen can open. One array query for the whole file, not one per
    // row.
    let drawings: Vec<&str> = parsed
        .requests
        .iter()
        .map(|row| row.weld_map_drawing_no.trim())
        .collect();
    let joints: Vec<&str> = parsed
        .requests
        .iter()
        .map(|row| row.joint_no.trim())
        .collect();
    let found = crate::db::query(
        "SELECT t.drawing_no::text AS drawing_no, t.joint_no::text AS joint_no
         FROM unnest($2::citext[], $3::citext[]) AS t(drawing_no, joint_no)
         WHERE EXISTS (
             SELECT 1 FROM weld_map_row m
             WHERE m.project_id = $1 AND m.weld_map_drawing_no = t.drawing_no
               AND m.joint_no = t.joint_no)",
    )
    .bind(project_id)
    .bind(&drawings)
    .bind(&joints)
    .fetch_all(&mut *tx)
    .await?;
    let found: std::collections::BTreeSet<(String, String)> = found
        .into_iter()
        .map(|row| (row.get("drawing_no"), row.get("joint_no")))
        .collect();
    for request in &parsed.requests {
        let key = (
            request.weld_map_drawing_no.trim().to_string(),
            request.joint_no.trim().to_string(),
        );
        if !found.contains(&key) {
            issues.push((
                request.source_row,
                format!(
                    "Drawing '{}' / joint '{}' is not in this project's weld map.",
                    key.0, key.1
                ),
            ));
        }
    }

    let stored = crate::db::query(
        "SELECT id, weld_map_drawing_no::text AS drawing_no, joint_no::text AS joint_no,
                method, request_date FROM qc_inspection WHERE project_id = $1 ORDER BY id",
    )
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    for row in stored {
        let id: i64 = row.get("id");
        let drawing: String = row.get("drawing_no");
        let joint: String = row.get("joint_no");
        let method: String = row.get("method");
        let date: chrono::NaiveDate = row.get("request_date");
        let key = InspectionLifecycleRules::attempt_key(
            Some(&drawing),
            Some(&joint),
            Some(&method),
            date,
        );
        if let Some((source_row, _)) = parsed
            .requests
            .iter()
            .map(|request| {
                (
                    request.source_row,
                    InspectionLifecycleRules::attempt_key(
                        Some(request.weld_map_drawing_no.trim()),
                        Some(request.joint_no.trim()),
                        Some(&request.method),
                        request.request_date,
                    ),
                )
            })
            .find(|(_, candidate)| *candidate == key)
        {
            issues.push((
                source_row,
                format!("Inspection {id} already has the same method/request date. Append a new dated attempt instead."),
            ));
        }
    }
    for request in &parsed.requests {
        let report = match &request.report_no {
            Some(report) => report,
            None => continue,
        };
        let key = InspectionLifecycleRules::report_key(Some(report));
        let taken: Option<i64> = crate::db::query_scalar(
            "SELECT inspection_id FROM qc_inspection_result
             WHERE project_id = $1 AND lower(btrim(report_no)) = $2 ORDER BY id LIMIT 1",
        )
        .bind(project_id)
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(taken) = taken {
            issues.push((
                request.source_row,
                format!("Report number '{report}' already belongs to inspection {taken} in this project."),
            ));
        }
    }
    Ok(issues)
}

async fn insert_one(
    tx: &mut PgConnection,
    project: &crate::materials::ProjectRef,
    source_name: &str,
    operation_id: &str,
    row: &QcImportRequest,
    user: &crate::auth::CurrentUser,
) -> ApiResult<(i32, i32)> {
    let drawing = row.weld_map_drawing_no.trim();
    let joint = row.joint_no.trim();
    let method = crate::qc::method_from_db_text(&row.method).ok_or_else(|| {
        ApiError::import_failed(
            "QC file refused; fix the named rows.",
            [(
                row.source_row.to_string(),
                format!("Unknown method '{}'.", row.method),
            )]
            .into_iter()
            .collect(),
        )
    })?;
    let request = wms_contract::qc::CreateInspectionRequest {
        weld_map_drawing_no: drawing.to_string(),
        joint_no: joint.to_string(),
        method,
        request_date: row.request_date,
        request_no: row.request_no.clone(),
        // The inspector is the importing account, never the workbook's free
        // text column (the parser blanks it and warns); `insert_request` stores
        // that account as `inspector_user_id`.
        inspector: None,
        coverage_percent: row.coverage_percent,
        reexam_repair_id: None,
        notes: row.notes.clone(),
    };
    let ndt_request_id: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM qc_ndt_request
         WHERE project_id = $1 AND lower(btrim(request_no)) = lower(btrim($2))
         ORDER BY id DESC LIMIT 1",
    )
    .bind(project.id)
    .bind(row.request_no.as_deref().unwrap_or(""))
    .fetch_optional(&mut *tx)
    .await?;
    let request_id = crate::qc::insert_request(
        tx,
        project.id,
        drawing,
        joint,
        &request,
        user.id,
        None,
        ndt_request_id,
    )
    .await?;
    let mut facts = 0;
    crate::qc::audit_shared(
        tx,
        project.org_id,
        user.id,
        operation_id,
        "qc_inspection",
        "Imported",
        Some(json!({ "sourceName": source_name, "operationId": operation_id })),
    )
    .await?;
    if !row.carry_result {
        return Ok((1, facts));
    }
    let inspection_date = row.inspection_date.ok_or_else(|| {
        ApiError::import_failed(
            "QC file refused; fix the named rows.",
            [(
                row.source_row.to_string(),
                "Inspection date is required for a result.".to_string(),
            )]
            .into_iter()
            .collect(),
        )
    })?;
    let result_row = crate::db::query(
        "INSERT INTO qc_inspection_result (inspection_id, project_id, weld_map_drawing_no,
                joint_no, inspection_date, report_no, acceptance_standard, acceptance_clause,
                result, inspector, inspector_user_id, notes, reexamines_repair_id, created_by)
         VALUES ($1,$2,$3::citext,$4::citext,$5,$6,$7,$8,$9,$10,$11,$12,NULL,$13)
         RETURNING id",
    )
    .bind(request_id)
    .bind(project.id)
    .bind(drawing)
    .bind(joint)
    .bind(inspection_date)
    .bind(InspectionLifecycleRules::normalize_report_no(
        row.report_no.as_deref(),
    ))
    .bind(crate::qc::clean_shared(row.acceptance_standard.as_deref()))
    .bind(crate::qc::clean_shared(row.acceptance_clause.as_deref()))
    .bind(row.result.as_deref().unwrap_or(InspectionResults::PENDING))
    // File inspector cells are ignored (parser blanks them and warns): the
    // account importing the contractor report is the inspector of record.
    .bind(Option::<String>::None)
    .bind(user.id)
    .bind(crate::qc::clean_shared(row.result_notes.as_deref()))
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| crate::qc::map_qc_write_error_shared(error, row.report_no.as_deref()))?;
    let result_id: i64 = result_row.get("id");
    crate::db::query(
        "UPDATE qc_inspection SET result_inspection_id = $1
         WHERE id = $2 AND result_inspection_id IS NULL",
    )
    .bind(result_id)
    .bind(request_id)
    .execute(&mut *tx)
    .await?;
    facts += 1;
    for defect in &row.defects {
        crate::db::query(
            "INSERT INTO qc_inspection_defect
                (result_id, project_id, defect_type, location, size, length, unit, notes, created_by)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(result_id)
        .bind(project.id)
        .bind(&defect.defect_type)
        .bind(&defect.location)
        .bind(defect.size)
        .bind(defect.length)
        .bind(crate::qc::clean_shared(defect.unit.as_deref()))
        .bind(crate::qc::clean_shared(defect.notes.as_deref()))
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
        facts += 1;
    }
    crate::qc::audit_shared(
        tx,
        project.org_id,
        user.id,
        operation_id,
        "qc_inspection_result",
        "Imported",
        Some(json!({ "sourceName": source_name, "reportNo": row.report_no })),
    )
    .await?;
    Ok((1, facts))
}

pub async fn import_workbook(
    pool: &PgPool,
    project: &crate::materials::ProjectRef,
    source_name: &str,
    source_sha256: &str,
    grid: &wms_file::Grid,
    defect_grid: Option<&wms_file::Grid>,
    user: &crate::auth::CurrentUser,
) -> ApiResult<crate::qc::ImportReport> {
    let parsed = wms_core::imports::qc_import::parse(grid, defect_grid);
    if let Some(error) = &parsed.error {
        return Err(ApiError::import_failed(
            error,
            std::collections::BTreeMap::new(),
        ));
    }
    let mut raw_issues = Vec::new();
    for issue in &parsed.issues {
        raw_issues.push((issue.source_row, issue.message.clone()));
    }
    for defect in &parsed.orphan_defects {
        raw_issues.push((
            defect.source_row,
            "Defect could not be linked to one result-bearing inspection in this file.".into(),
        ));
    }
    if !raw_issues.is_empty() {
        return Err(ApiError::import_failed(
            "QC file refused; fix the named rows.",
            issues_to_rows(raw_issues),
        ));
    }
    if parsed.requests.is_empty() {
        return Err(ApiError::import_failed(
            "QC file refused: no inspection rows.",
            std::collections::BTreeMap::new(),
        ));
    }

    let mut tx = pool.begin().await?;
    let pre = precheck(&mut tx, project.id, &parsed).await?;
    if !pre.is_empty() {
        tx.rollback().await.ok();
        let grouped = pre.into_iter().fold(
            std::collections::BTreeMap::<usize, Vec<String>>::new(),
            |mut map, (row, message)| {
                map.entry(row).or_default().push(message);
                map
            },
        );
        let rows = grouped
            .into_iter()
            .map(|(row, messages)| (row.to_string(), messages.join("  ")))
            .collect();
        return Err(ApiError::import_failed(
            "QC file refused; fix the named rows.",
            rows,
        ));
    }

    let operation_id = crate::materials::new_operation_id();
    let batch_id: i64 = crate::db::query(
        "INSERT INTO qc_import_batch
             (project_id, dataset_kind, source_name, source_sha256, source_sheet,
              row_count, mapping_revision, operation_id, created_by)
         VALUES ($1,'QC',$2,$3,$4,$5,$6,$7,$8) RETURNING id",
    )
    .bind(project.id)
    .bind(source_name)
    .bind(source_sha256)
    .bind(wms_core::imports::qc_import::SHEET)
    .bind(parsed.requests.len() as i32)
    .bind("QC-IMPORT-1")
    .bind(&operation_id)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?
    .get("id");
    // Multi-row VALUES, 200 rows per statement, still one transaction.
    for chunk in parsed.requests.chunks(200) {
        let mut sql = String::from(
            "INSERT INTO qc_import_source_row (batch_id, source_row, fields_json) VALUES ",
        );
        for index in 0..chunk.len() {
            if index > 0 {
                sql.push_str(", ");
            }
            let base = index * 3 + 1;
            sql.push_str(&format!("(${base}, ${}, ${})", base + 1, base + 2));
        }
        let mut query = crate::db::query(&sql);
        for item in chunk {
            query = query
                .bind(batch_id)
                .bind(item.source_row as i32)
                .bind(serde_json::json!({
                    "weldMapDrawingNo": item.weld_map_drawing_no,
                    "jointNo": item.joint_no,
                    "method": item.method,
                    "requestDate": item.request_date,
                    "reportNo": item.report_no,
                }));
        }
        query.execute(&mut *tx).await?;
    }
    let mut created_requests = 0;
    let mut created_facts = 0;
    for row in &parsed.requests {
        let (requests, facts) =
            insert_one(&mut tx, project, source_name, &operation_id, row, user).await?;
        created_requests += requests;
        created_facts += facts;
    }
    crate::qc::audit_shared(
        &mut tx,
        project.org_id,
        user.id,
        &operation_id,
        "qc_import_batch",
        "Imported",
        Some(json!({
            "batchId": batch_id,
            "sourceName": source_name,
            "rows": parsed.requests.len(),
            "createdRequests": created_requests,
            "createdFacts": created_facts,
        })),
    )
    .await?;
    tx.commit().await?;
    let mut warnings = parsed.warnings;
    warnings.push(
        "Inspector/ResultInspector cells are ignored: the inspector is the account that imports the report."
            .into(),
    );
    Ok(crate::qc::ImportReport {
        row_count: parsed.requests.len() as i32,
        // The contract has two counters. A QC row creates one inspection
        // request plus the result/defect facts beside it; the split stays in
        // the audit document, and the desktop's "N created, M updated" message
        // now decodes instead of failing after the server committed.
        created: created_requests,
        updated: created_facts,
        warnings,
    })
}
