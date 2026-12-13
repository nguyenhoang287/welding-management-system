use super::*;

/// Build one row. Every catalogue key is present; a blank fact is "".
pub fn row(facts: &JointFacts, tz: chrono_tz::Tz) -> DataControlRowDto {
    let mut values: BTreeMap<String, String> = DATA_CONTROL_COLUMNS
        .iter()
        .map(|column| (column.key.to_string(), String::new()))
        .collect();

    let fit_up = latest(facts, "FitUp");
    let visual = latest(facts, "VT");
    let required = core_required_methods(&facts.requirements);
    let verdict = |inspection: Option<&crate::qc_data::Inspection>| {
        inspection.map(|item| MethodVerdict {
            method: item.method.clone(),
            accepted: item.result.as_deref() == Some("Accept"),
            pending: item
                .result
                .as_deref()
                .is_none_or(|value| value == "Pending"),
            has_report: item
                .report_no
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty()),
            date: item.inspection_date,
        })
    };
    let verdicts: Vec<MethodVerdict> = ["UT", "PAUT", "RT", "MT", "PT", "MTAG", "PWHT", "LAM"]
        .iter()
        .filter_map(|method| verdict(latest(facts, method)))
        .collect();
    // LAM is a UT lamination check: an accepted UT proves the examination, but
    // the customer's Lamination report document is the deliverable. Both are
    // required when the numeric LAM percentage is above zero; the shared rule
    // keeps the QC summary and the approval snapshot agreeing with this grid.
    let lamination_required = flag(requirement(facts, "LAM")) == "x";
    let lamination_report_present = facts
        .reports
        .iter()
        .any(|document| document.kind == "Lamination" && !document.report_no.trim().is_empty());
    let input = CompletionInput {
        required: required.clone(),
        verdicts,
        fit_up: verdict(fit_up),
        visual: verdict(visual),
        open_holds: facts.open_holds,
        missing_wps: facts
            .wps_no
            .as_deref()
            .is_none_or(|value| value.trim().is_empty()),
        wps_unlinked: facts.wps_needs_review,
        missing_position: facts
            .weld_position
            .as_deref()
            .is_none_or(|value| value.trim().is_empty()),
        missing_location: facts
            .weld_location
            .as_deref()
            .is_none_or(|value| value.trim().is_empty()),
        open_repair: facts.open_repair,
        lamination_report_missing: lamination_required && !lamination_report_present,
    };
    let (status, issues) = completion_and_issues(&input);
    let (error_info, error_status) = error_summary(&issues);
    let stamps = edit_stamps(facts);
    let modified = last_edit(&stamps);
    let technicians = technician_names(facts);
    let request = latest_request(facts);
    let defect = facts.defects.iter().max_by_key(|item| item.id);
    let welding_date = welding_completed_date(facts);
    let qc_at = latest_result_at(facts);

    // Identification & contract.
    set_opt(
        &mut values,
        "isSubcontractor",
        facts.is_subcontractor.clone(),
    );
    set_opt(&mut values, "facility", facts.facility_code.clone());
    set(&mut values, "drawingNo", &facts.drawing_no);
    set(&mut values, "jointNo", &facts.joint_no);
    set_opt(&mut values, "weldType", facts.weld_type.clone());
    set_opt(
        &mut values,
        "weldCategory",
        facts
            .structural_category
            .clone()
            .or_else(|| facts.cat.clone()),
    );
    set_opt(
        &mut values,
        "revNo",
        facts
            .wm_rev
            .clone()
            .or_else(|| facts.rev.clone())
            .or_else(|| facts.afc_rev.clone()),
    );
    set_opt(
        &mut values,
        "sheet",
        facts.wm_sheet.clone().or_else(|| facts.afc_sheet.clone()),
    );
    set_opt(&mut values, "location", facts.weld_location.clone());
    set_opt(
        &mut values,
        "drawingLocation",
        facts.drawing_location.clone(),
    );
    set_opt(&mut values, "weldPosition", facts.weld_position.clone());
    set_opt(&mut values, "wpsNo", facts.wps_no.clone());

    // Design percentages & NDT requirements.
    set_opt(&mut values, "lamRate", facts.utlam_percent.clone());
    set_opt(&mut values, "utPercent", facts.ut_percent.clone());
    set_opt(&mut values, "pautPercent", facts.paut_percent.clone());
    set_opt(&mut values, "rtPercent", facts.rt_percent.clone());
    set_opt(&mut values, "mtPercent", facts.mt_percent.clone());
    set_opt(&mut values, "ptPercent", facts.pt_percent.clone());
    set_opt(&mut values, "pwhtPercent", facts.pwht_percent.clone());
    set_opt(&mut values, "ndtByLength", facts.length_ndt.clone());
    // NDTByLength is the recorded NDT length; Lamination request/result cells
    // stay blank until that module exists (documented in the plan).

    // Geometry & material.
    set_opt(&mut values, "size", facts.size.clone());
    set_opt(&mut values, "length", facts.length_weld.clone());
    set_opt(&mut values, "lengthNdt", facts.length_ndt.clone());
    set_opt(&mut values, "thick", facts.thickness_weld.clone());
    set_opt(
        &mut values,
        "lamThicknessMm",
        facts.lam_thickness_mm.clone(),
    );
    set_opt(
        &mut values,
        "consumableLotNo",
        facts.consumable_lot_no.clone(),
    );
    set(&mut values, "welderId", &welder_names(facts));

    // Defect (latest one; the full list stays in the drawer/history).
    if let Some(defect) = defect {
        set(&mut values, "defectId", &defect.id.to_string());
        set_opt(&mut values, "defectLengthSize", decimal_text(defect.size));
        set_opt(&mut values, "defectLength", decimal_text(defect.length));
        set(&mut values, "defectType", &defect.defect_type);
        set_opt(&mut values, "defectTypeLength", decimal_text(defect.length));
        set(&mut values, "defectLocation", &defect.location);
    }

    // Fit-up.
    fill_document(&mut values, "fitUp", fit_up);
    // Visual.
    fill_document(&mut values, "visual", visual);
    set(
        &mut values,
        "weldingCompletedDate",
        &date_text(welding_date),
    );
    set_opt(
        &mut values,
        "visualInspector",
        visual.and_then(|inspection| inspection.inspector.clone()),
    );

    // Pieces.
    set_opt(&mut values, "pieceNo1", facts.piece_mark_no.clone());
    set_opt(
        &mut values,
        "pieceDescription1",
        facts.piece_description.clone(),
    );
    set_opt(&mut values, "pieceNo2", facts.piece_mark_no02.clone());
    set_opt(
        &mut values,
        "pieceDescription2",
        facts.piece_description_no02.clone(),
    );

    // Traceability / IRN / QC stamp.
    let traceability = report(facts, "Traceability");
    let irn = report(facts, "IRN");
    set_opt(
        &mut values,
        "traceabilityReportNo",
        traceability.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "irnReportNo",
        irn.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "irnReportDate",
        irn.and_then(|document| document.report_date)
            .map(date_value),
    );
    set(&mut values, "qcTime", &time_text(qc_at, tz));
    set(
        &mut values,
        "qcDate",
        &date_text(qc_at.map(|at| at.with_timezone(&tz).date_naive())),
    );

    // Requirement flags.
    set(&mut values, "lamFlag", flag(requirement(facts, "LAM")));
    set(&mut values, "utFlag", flag(requirement(facts, "UT")));
    set(&mut values, "pautFlag", flag(requirement(facts, "PAUT")));
    set(&mut values, "rtFlag", flag(requirement(facts, "RT")));
    set(&mut values, "mtFlag", flag(requirement(facts, "MT")));
    set(&mut values, "ptFlag", flag(requirement(facts, "PT")));
    set(
        &mut values,
        "mtagFlag",
        if latest(facts, "MTAG").is_some() {
            "x"
        } else {
            ""
        },
    );
    set(
        &mut values,
        "ndtRequested",
        if request.is_some()
            || facts
                .inspections
                .iter()
                .any(|inspection| inspection.ndt_request_id.is_some())
        {
            "x"
        } else {
            ""
        },
    );
    set_opt(
        &mut values,
        "qcVisualRemark",
        visual.and_then(document_note),
    );

    // NDT request header.
    if let Some(request) = request {
        set(&mut values, "ndtRequestNo", &request.request_no);
        set(
            &mut values,
            "ndtRequestDate",
            &date_value(request.request_date),
        );
        set_opt(&mut values, "ndtRemark", request.notes.clone());
    }

    // NDT results.
    fill_method(&mut values, facts, "UT", "ut");
    set_opt(
        &mut values,
        "utEntryDate",
        latest(facts, "UT")
            .and_then(|inspection| inspection.result_created_at)
            .map(|at| date_value(at.with_timezone(&tz).date_naive())),
    );
    fill_method(&mut values, facts, "PAUT", "paut");
    fill_method(&mut values, facts, "RT", "rt");
    fill_method(&mut values, facts, "MT", "mt");
    fill_method(&mut values, facts, "PT", "pt");
    fill_method(&mut values, facts, "MTAG", "mtag");

    // Summary / hardness.
    let summary = report(facts, "Summary");
    let hardness = report(facts, "Hardness");
    set_opt(
        &mut values,
        "summaryReportNo",
        summary.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "summaryReportDate",
        summary
            .and_then(|document| document.report_date)
            .map(date_value),
    );
    set_opt(
        &mut values,
        "summaryRemark",
        summary.and_then(|document| document.notes.clone()),
    );
    set_opt(
        &mut values,
        "hardnessReportNo",
        hardness.map(|document| document.report_no.clone()),
    );

    // Lamination report. The request fields are blank until that module exists.
    let lamination = report(facts, "Lamination");
    set_opt(
        &mut values,
        "laminationReportNo",
        lamination.map(|document| document.report_no.clone()),
    );
    set_opt(
        &mut values,
        "laminationReportDate",
        lamination
            .and_then(|document| document.report_date)
            .map(date_value),
    );

    // Admin.
    set_opt(&mut values, "ndtTechnician", technicians);
    set(&mut values, "status", status.label());
    set(&mut values, "errorInfo", &error_info);
    set(&mut values, "errorStatus", &error_status.to_string());
    set_opt(
        &mut values,
        "modifiedDate",
        modified.map(|stamp| datetime_value(stamp.at, tz)),
    );
    set_opt(
        &mut values,
        "modifiedBy",
        modified.and_then(|stamp| stamp.by.clone()),
    );
    set_opt(&mut values, "deck", facts.deck.clone());
    set_opt(&mut values, "subDeck", facts.sub_deck.clone());

    let mut report_versions = BTreeMap::new();
    // Facts arrive in descending document id, the same precedence as report().
    for report in &facts.reports {
        report_versions.entry(report.kind.clone()).or_insert(
            wms_contract::data_control::ReportVersion {
                report_id: report.id,
                version: report.version,
            },
        );
    }
    DataControlRowDto {
        weld_map_id: facts.weld_map_id,
        drawing_no: facts.drawing_no.clone(),
        joint_no: facts.joint_no.clone(),
        version: facts.version,
        values,
        report_versions,
    }
}

pub(super) fn set(values: &mut BTreeMap<String, String>, key: &str, value: &str) {
    values.insert(key.to_string(), value.to_string());
}

pub(super) fn set_opt(values: &mut BTreeMap<String, String>, key: &str, value: Option<String>) {
    values.insert(key.to_string(), value.unwrap_or_default());
}

pub(super) fn date_value(value: NaiveDate) -> String {
    value.format("%d/%m/%Y").to_string()
}

pub(super) fn date_text(value: Option<NaiveDate>) -> String {
    value.map(date_value).unwrap_or_default()
}

pub(super) fn datetime_value(value: DateTime<Utc>, tz: chrono_tz::Tz) -> String {
    // The project's timezone decides the displayed wall clock; storage is UTC.
    value
        .with_timezone(&tz)
        .format("%d/%m/%Y %H:%M")
        .to_string()
}

pub(super) fn time_text(value: Option<DateTime<Utc>>, tz: chrono_tz::Tz) -> String {
    value
        .map(|at| at.with_timezone(&tz).format("%H:%M").to_string())
        .unwrap_or_default()
}

pub(super) fn decimal_text(value: Option<Decimal>) -> Option<String> {
    value.map(|number| number.normalize().to_string())
}

pub(super) fn result_code(value: Option<&str>) -> String {
    match value {
        Some("Accept") => "ACC".to_string(),
        Some("Reject") => "REJ".to_string(),
        Some("Repair") => "REP".to_string(),
        Some("Rework") => "RWK".to_string(),
        Some("Pending") => "PEND".to_string(),
        _ => String::new(),
    }
}

/// A method is required only when its normalised numeric requirement is > 0.
pub(super) fn requirement<'a>(
    facts: &'a crate::qc_data::JointFacts,
    method: &str,
) -> Option<&'a wms_core::quality::NdtRequirement> {
    facts.requirements.iter().find(|item| item.method == method)
}

pub(super) fn flag(requirement: Option<&wms_core::quality::NdtRequirement>) -> &'static str {
    if requirement.is_some_and(|item| {
        !item.needs_review
            && item
                .percent
                .is_some_and(|percent| percent > rust_decimal::Decimal::ZERO)
    }) {
        "x"
    } else {
        ""
    }
}

pub(super) fn latest<'a>(
    facts: &'a crate::qc_data::JointFacts,
    method: &str,
) -> Option<&'a crate::qc_data::Inspection> {
    facts
        .inspections
        .iter()
        .filter(|inspection| inspection.method == method)
        .max_by_key(|inspection| inspection.id)
}
pub(super) fn report<'a>(facts: &'a JointFacts, kind: &str) -> Option<&'a ReportDoc> {
    facts
        .reports
        .iter()
        .filter(|document| document.kind == kind)
        .max_by_key(|document| document.id)
}

pub(super) fn latest_request(facts: &JointFacts) -> Option<&NdtRequest> {
    facts.ndt_requests.values().max_by_key(|request| request.id)
}

pub(super) fn latest_result_at(facts: &JointFacts) -> Option<DateTime<Utc>> {
    facts
        .inspections
        .iter()
        .filter_map(|inspection| inspection.result_created_at)
        .max()
}

pub(super) fn technician_names(facts: &JointFacts) -> Option<String> {
    let names: Vec<Option<String>> = ["UT", "PAUT", "RT", "MT", "PT", "MTAG"]
        .iter()
        .filter_map(|method| latest(facts, method))
        .map(|inspection| inspection.inspector.clone())
        .collect();
    ndt_technician(&names)
}

pub(super) fn edit_stamps(facts: &JointFacts) -> Vec<EditStamp> {
    let mut stamps = vec![EditStamp {
        at: facts.updated_at,
        by: facts.updated_by_name.clone(),
    }];
    for event in &facts.events {
        stamps.push(EditStamp {
            at: event.created_at,
            by: event.created_by_name.clone(),
        });
    }
    for inspection in &facts.inspections {
        stamps.push(match inspection.result_created_at {
            Some(at) => EditStamp {
                at,
                by: inspection.result_created_by_name.clone(),
            },
            None => EditStamp {
                at: inspection.created_at,
                by: inspection.created_by_name.clone(),
            },
        });
    }
    for defect in &facts.defects {
        stamps.push(EditStamp {
            at: defect.created_at,
            by: defect.created_by_name.clone(),
        });
    }
    for request in facts.ndt_requests.values() {
        stamps.push(EditStamp {
            at: request.created_at,
            by: request.created_by_name.clone(),
        });
    }
    for document in &facts.reports {
        stamps.push(EditStamp {
            at: document.updated_at,
            by: document.updated_by_name.clone(),
        });
    }
    stamps
}

pub(super) fn welding_completed_date(facts: &JointFacts) -> Option<NaiveDate> {
    facts
        .events
        .iter()
        .filter(|event| event.stage == JointStage::Welding)
        .rev()
        .find_map(|event| event.event_date)
}

pub(super) fn welder_names(facts: &JointFacts) -> String {
    let mut names: Vec<&str> = Vec::new();
    for event in &facts.events {
        if event.stage != JointStage::Welding {
            continue;
        }
        if let Some(name) = event
            .welder_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names.join("/")
}

pub(super) fn document_note(inspection: &Inspection) -> Option<String> {
    inspection
        .result_notes
        .clone()
        .or_else(|| inspection.request_notes.clone())
}

pub(super) fn fill_document(
    values: &mut BTreeMap<String, String>,
    prefix: &str,
    inspection: Option<&Inspection>,
) {
    let request_no = format!("{prefix}RequestNo");
    let request_date = format!("{prefix}RequestDate");
    let remark = format!("{prefix}Remark");
    let report_no = format!("{prefix}ReportNo");
    let report_date = format!("{prefix}ReportDate");
    let result = format!("{prefix}Result");
    set_opt(
        values,
        &request_no,
        inspection.and_then(|inspection| inspection.request_no.clone()),
    );
    set_opt(
        values,
        &request_date,
        inspection
            .and_then(|inspection| inspection.request_date)
            .map(date_value),
    );
    set_opt(values, &remark, inspection.and_then(document_note));
    set_opt(
        values,
        &report_no,
        inspection.and_then(|inspection| inspection.report_no.clone()),
    );
    set_opt(
        values,
        &report_date,
        inspection
            .and_then(|inspection| inspection.inspection_date)
            .map(date_value),
    );
    set_opt(
        values,
        &result,
        inspection
            .and_then(|inspection| inspection.result.as_deref())
            .map(|result| result_code(Some(result)))
            .filter(|value| !value.is_empty()),
    );
}

pub(super) fn fill_method(
    values: &mut BTreeMap<String, String>,
    facts: &JointFacts,
    method: &str,
    prefix: &str,
) {
    let inspection = latest(facts, method);
    let report_no = format!("{prefix}ReportNo");
    let result = format!("{prefix}Result");
    let report_date = format!("{prefix}ReportDate");
    set_opt(
        values,
        &report_no,
        inspection.and_then(|inspection| inspection.report_no.clone()),
    );
    set_opt(
        values,
        &result,
        inspection
            .and_then(|inspection| inspection.result.as_deref())
            .map(|result| result_code(Some(result)))
            .filter(|value| !value.is_empty()),
    );
    set_opt(
        values,
        &report_date,
        inspection
            .and_then(|inspection| inspection.inspection_date)
            .map(date_value),
    );
}
