//! The NDT report dialog: one joint, six methods, append-only attempts.
//!
//! <para>The sheet is the page; this dialog is what a double-click opens. It
//! reads every attempt on the joint through the existing QC list endpoint and
//! writes one report through `POST .../qc/inspections:record` as a single
//! outbox entry. The server reuses an open attempt for the method or opens
//! one, then appends the result and its defects. Nothing here updates an old
//! attempt: a correction is another report number.</para>

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::NaiveDate;
use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_contract::data_control::DataControlRowDto;
use wms_contract::qc::{
    DefectDto, InspectionDto, InspectionMethod, InspectionResult, NewInspectionDefect,
    RecordInspectionReportRequest,
};
use wms_storage::SqliteStore;
use wms_sync::{OutboxStatus, SyncStore};

use crate::qc_pending::PendingQcWrite;

const NDT_METHODS: [InspectionMethod; 6] = [
    InspectionMethod::UT,
    InspectionMethod::PAUT,
    InspectionMethod::RT,
    InspectionMethod::MT,
    InspectionMethod::PT,
    InspectionMethod::MTAG,
];

fn method_prefix(method: InspectionMethod) -> &'static str {
    match method {
        InspectionMethod::UT => "ut",
        InspectionMethod::PAUT => "paut",
        InspectionMethod::RT => "rt",
        InspectionMethod::MT => "mt",
        InspectionMethod::PT => "pt",
        InspectionMethod::MTAG => "mtag",
        _ => "",
    }
}

fn required(row: &DataControlRowDto, method: InspectionMethod) -> bool {
    if method == InspectionMethod::UT
        && row
            .values
            .get("lamFlag")
            .is_some_and(|value| value.eq_ignore_ascii_case("x"))
    {
        return true;
    }
    let prefix = method_prefix(method);
    !prefix.is_empty()
        && row
            .values
            .get(&format!("{prefix}Flag"))
            .is_some_and(|value| value.eq_ignore_ascii_case("x"))
}

fn default_method(row: &DataControlRowDto) -> InspectionMethod {
    NDT_METHODS
        .into_iter()
        .find(|method| required(row, *method))
        .unwrap_or(InspectionMethod::UT)
}

fn latest_for(inspections: &[InspectionDto], method: InspectionMethod) -> Option<&InspectionDto> {
    inspections
        .iter()
        .filter(|inspection| inspection.method == method)
        .max_by_key(|inspection| inspection.id)
}

fn result_label(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "Pending",
        InspectionResult::Accept => "Accept",
        InspectionResult::Reject => "Reject",
        InspectionResult::Repair => "Repair",
        InspectionResult::Rework => "Rework",
    }
}

fn result_tone(result: InspectionResult) -> &'static str {
    match result {
        InspectionResult::Pending => "neutral",
        InspectionResult::Accept => "ok",
        InspectionResult::Reject => "bad",
        InspectionResult::Repair | InspectionResult::Rework => "warn",
    }
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(text, "%d/%m/%Y").ok())
}

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn date_text(date: Option<NaiveDate>) -> String {
    date.map(|date| date.to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn report_text(report: Option<String>) -> String {
    report.unwrap_or_else(|| "no report".to_string())
}

fn parse_optional_number(
    text: &str,
    field: &str,
    errors: &mut BTreeMap<String, String>,
) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match text.replace(',', ".").parse::<f64>() {
        Ok(value) if value >= 0.0 => Some(value),
        _ => {
            errors.insert(
                field.to_string(),
                "Enter a number that is zero or greater.".into(),
            );
            None
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DraftExit {
    Close,
    Method(InspectionMethod),
}

#[component]
pub fn NdtReportDialog(
    row: DataControlRowDto,
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    on_error: EventHandler<String>,
    on_notice: EventHandler<String>,
    on_close: EventHandler<()>,
    on_saved: EventHandler<()>,
) -> Element {
    let mut inspections = use_signal(Vec::<InspectionDto>::new);
    let mut loading = use_signal(|| true);
    let mut load_error = use_signal(|| None::<String>);
    let mut method = use_signal(|| default_method(&row));
    let mut report_no = use_signal(String::new);
    let initial_date = use_hook(|| crate::today::local_today().format("%Y-%m-%d").to_string());
    let mut report_date = use_signal(|| initial_date.clone());
    let mut result = use_signal(|| InspectionResult::Accept);
    let mut inspector = use_signal(String::new);
    let mut standard = use_signal(String::new);
    let mut clause = use_signal(String::new);
    let mut notes = use_signal(String::new);
    let mut defect_type = use_signal(String::new);
    let mut defect_location = use_signal(String::new);
    let mut defect_length = use_signal(String::new);
    let mut defect_unit = use_signal(String::new);
    let mut defects = use_signal(Vec::<NewInspectionDefect>::new);
    let mut defect_error = use_signal(|| None::<String>);
    type DefectHistory = (
        InspectionMethod,
        i64,
        Option<Result<Vec<DefectDto>, String>>,
    );
    let mut history_defects = use_signal(|| None::<DefectHistory>);
    let mut history_generation = use_signal(|| 0u64);
    let mut errors = use_signal(BTreeMap::<String, String>::new);
    let mut busy = use_signal(|| false);

    let mut discard = use_signal(|| None::<DraftExit>);
    let request_exit = use_callback(move |action: DraftExit| {
        if busy() || matches!(action, DraftExit::Method(next) if next == method()) {
            return;
        }
        let dirty = [
            &report_no,
            &inspector,
            &standard,
            &clause,
            &notes,
            &defect_type,
            &defect_location,
            &defect_length,
            &defect_unit,
        ]
        .iter()
        .any(|field| !field.read().is_empty())
            || report_date() != initial_date
            || result() != InspectionResult::Accept
            || !defects.read().is_empty();
        if dirty {
            discard.set(Some(action));
        } else {
            match action {
                DraftExit::Close => on_close.call(()),
                DraftExit::Method(next) => method.set(next),
            }
        }
    });

    let drawing = row.drawing_no.clone();
    let joint = row.joint_no.clone();
    let load_code = project_code.clone();
    let load_drawing = drawing.clone();
    let load_joint = joint.clone();
    use_effect(move || {
        let code = load_code.clone();
        let drawing = load_drawing.clone();
        let joint = load_joint.clone();
        let client = api.read().clone();
        spawn(async move {
            loading.set(true);
            match client.qc_joint_inspections(&code, &drawing, &joint).await {
                Ok(list) => {
                    inspections.set(list);
                    load_error.set(None);
                }
                Err(error) => load_error.set(Some(error.to_string())),
            }
            loading.set(false);
        });
    });

    // The selected method owns the defect list: load the latest attempt's
    // defects whenever the method or the attempt list changes.
    let defect_code = project_code.clone();
    use_effect(move || {
        let selected = method();
        let latest = latest_for(&inspections(), selected).cloned();
        let client = api.read().clone();
        let code = defect_code.clone();
        let generation = (*history_generation.peek()).wrapping_add(1);
        history_generation.set(generation);
        match latest {
            Some(item) => {
                history_defects.set(Some((selected, item.id, None)));
                spawn(async move {
                    let result = client
                        .qc_defects(&code, item.id)
                        .await
                        .map_err(|error| error.to_string());
                    if *history_generation.peek() == generation {
                        history_defects.set(Some((selected, item.id, Some(result))));
                    }
                });
            }
            None => history_defects.set(None),
        }
    });

    // A new method is a new report: clear the draft fields, keep the date.
    use_effect(move || {
        let _ = method();
        report_no.set(String::new());
        inspector.set(String::new());
        standard.set(String::new());
        clause.set(String::new());
        notes.set(String::new());
        result.set(InspectionResult::Accept);
        defects.set(Vec::new());
        defect_type.set(String::new());
        defect_location.set(String::new());
        defect_length.set(String::new());
        defect_unit.set(String::new());
        defect_error.set(None);
        errors.set(BTreeMap::new());
    });

    let add_defect = move |_| {
        let mut found = BTreeMap::new();
        let kind = defect_type().trim().to_string();
        let location = defect_location().trim().to_string();
        if kind.is_empty() {
            found.insert(
                "defectType".to_string(),
                "Defect type is required.".to_string(),
            );
        }
        if location.is_empty() {
            found.insert("location".to_string(), "Location is required.".to_string());
        }
        let length = parse_optional_number(&defect_length(), "length", &mut found);
        let unit = nonempty(&defect_unit());
        if !found.is_empty() {
            defect_error.set(Some(
                found
                    .values()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "Check the defect fields.".into()),
            ));
            return;
        }
        defect_error.set(None);
        defects.write().push(NewInspectionDefect {
            defect_type: kind,
            location,
            size: None,
            length,
            unit,
            notes: None,
        });
        defect_type.set(String::new());
        defect_location.set(String::new());
        defect_length.set(String::new());
        defect_unit.set(String::new());
    };

    let submit = {
        let client = api.read().clone();
        let local = store.read().clone();
        let code = project_code.clone();
        let drawing = drawing.clone();
        let joint = joint.clone();
        move |_| {
            if busy() {
                return;
            }
            let mut found = BTreeMap::new();
            let Some(date) = parse_date(&report_date()) else {
                found.insert(
                    "inspectionDate".to_string(),
                    "Enter the inspection date as YYYY-MM-DD.".to_string(),
                );
                errors.set(found);
                return;
            };
            let result_now = result();
            let report = nonempty(&report_no());
            if result_now == InspectionResult::Accept && report.is_none() {
                found.insert(
                    "reportNo".to_string(),
                    "Accept requires a report number.".to_string(),
                );
            }
            if result_now == InspectionResult::Accept && nonempty(&standard()).is_none() {
                found.insert(
                    "acceptanceStandard".to_string(),
                    "Accept requires an acceptance code or standard.".to_string(),
                );
            }
            if result_now == InspectionResult::Accept && nonempty(&clause()).is_none() {
                found.insert(
                    "acceptanceClause".to_string(),
                    "Accept requires an acceptance clause.".to_string(),
                );
            }
            if !found.is_empty() {
                errors.set(found);
                return;
            }
            errors.set(BTreeMap::new());
            let request = RecordInspectionReportRequest {
                weld_map_drawing_no: drawing.clone(),
                joint_no: joint.clone(),
                method: method(),
                inspection_date: date,
                request_date: Some(date),
                request_no: None,
                report_no: report,
                acceptance_standard: nonempty(&standard()),
                acceptance_clause: nonempty(&clause()),
                result: result_now,
                inspector: nonempty(&inspector()),
                notes: nonempty(&notes()),
                coverage_percent: None,
                defects: defects(),
            };
            let write = PendingQcWrite::report(code.clone(), request);
            let client_for_save = client.clone();
            let local_for_save = local.clone();
            busy.set(true);
            spawn(async move {
                let outcome = match write {
                    Err(error) => Err(error.to_string()),
                    Ok(write) => {
                        let id = write.id.clone();
                        match local_for_save
                            .enqueue(client_for_save.stamp_entry(write.to_entry()))
                            .await
                        {
                            Err(error) => Err(error.to_string()),
                            Ok(()) => {
                                match client_for_save.drain_outbox(local_for_save.as_ref()).await {
                                    Err(error) => Err(error.to_string()),
                                    Ok(_) => match local_for_save.pending().await {
                                        Err(error) => Err(format!(
                                            "The report was queued locally, but its server status could not be confirmed: {error}"
                                        )),
                                        Ok(entries) => match entries
                                            .into_iter()
                                            .find(|entry| entry.id == id)
                                        {
                                            None => Ok(false),
                                            Some(entry) => match entry.status {
                                                OutboxStatus::Conflict => Err(entry
                                                    .conflict_json
                                                    .clone()
                                                    .unwrap_or_else(|| {
                                                        "This report conflicts with the server."
                                                            .into()
                                                    })),
                                                OutboxStatus::Failed
                                                    if entry.next_retry_at.is_none() =>
                                                {
                                                    Err(entry.last_error.clone().unwrap_or_else(
                                                        || "The server refused this report.".into(),
                                                    ))
                                                }
                                                _ => Ok(true),
                                            },
                                        },
                                    },
                                }
                            }
                        }
                    }
                };
                busy.set(false);
                match outcome {
                    Ok(waiting) => {
                        if waiting {
                            on_notice.call("Saved on this computer; waiting to be sent.".into());
                        } else {
                            on_notice.call("Saved.".into());
                        }
                        on_saved.call(());
                    }
                    Err(message) => on_error.call(message),
                }
            });
        }
    };

    let selected = method();
    let attempts: Vec<InspectionDto> = inspections()
        .into_iter()
        .filter(|inspection| inspection.method == selected)
        .collect();
    let latest = attempts.first().cloned();
    let required_now = required(&row, selected);
    let percent_key = format!("{}Percent", method_prefix(selected));
    let percent = row
        .values
        .get(&percent_key)
        .filter(|value| !value.trim().is_empty())
        .cloned();
    let form_errors = errors();
    let defect_message = defect_error();
    let known_defects = history_defects().and_then(|(target_method, id, result)| {
        if target_method == selected && latest.as_ref().is_some_and(|item| item.id == id) {
            result
        } else {
            None
        }
    });

    rsx! {
        div { class: "scrim", onclick: move |_| request_exit.call(DraftExit::Close),
            div {
                id: "ndt-report-panel",
                onmounted: move |_| crate::ui::focus_mounted_modal("ndt-report-panel", ".dc-scroll"),
                class: "dialog ndt-dialog",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "NDT report",
                tabindex: "-1",
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        event.stop_propagation();
                        if discard.read().is_some() {
                            discard.set(None);
                        } else {
                            request_exit.call(DraftExit::Close);
                        }
                    }
                },
                onclick: move |event| event.stop_propagation(),
                header {
                    div {
                        h2 { "NDT report" }
                        p { class: "page-sub",
                            "{drawing} · {joint}"
                            if let Some(wps) = row.values.get("wpsNo").filter(|value| !value.trim().is_empty()) {
                                " · WPS {wps}"
                            }
                        }
                    }
                    button { class: "btn ghost sm", disabled: busy(), onclick: move |_| request_exit.call(DraftExit::Close), "Close" }
                }
                div { class: "dialog-body",
                    if loading() {
                        p { class: "page-sub", "Loading attempts…" }
                    } else if let Some(message) = load_error() {
                        p { class: "field-error", "{message}" }
                    } else {
                        div { class: "seg ndt-methods",
                            for method_option in NDT_METHODS {
                                button {
                                    key: "{method_option:?}",
                                    class: "seg-item",
                                    r#type: "button",
                                    "aria-pressed": if method_option == selected { "true" } else { "false" },
                                    disabled: busy(),
                                    onclick: move |_| request_exit.call(DraftExit::Method(method_option)),
                                    "{method_option.label()}"
                                    if required(&row, method_option) {
                                        span { class: "ndt-required", "•" }
                                    }
                                }
                            }
                        }
                        p { class: "page-sub",
                            if required_now {
                                "Required on the weld map"
                                if let Some(percent) = percent.clone() {
                                    " · {percent}%"
                                }
                            } else {
                                "Not required on the weld map — recording it is still allowed."
                            }
                        }

                        if let Some(latest) = latest.clone() {
                            div { class: "ndt-attempt",
                                div { class: "filters",
                                    strong { "Latest attempt" }
                                    span { class: "pill {result_tone(latest.result)}", "{result_label(latest.result)}" }
                                    span { class: "page-sub",
                                        {date_text(latest.inspection_date)}
                                        if let Some(report) = latest.report_no.clone() {
                                            " · {report}"
                                        }
                                    }
                                    if let Some(name) = latest.inspector.clone() {
                                        span { class: "page-sub", "{name}" }
                                    }
                                }
                                if let (Some(standard), Some(clause)) = (latest.acceptance_standard.clone(), latest.acceptance_clause.clone()) {
                                    p { class: "page-sub", "{standard} · {clause}" }
                                }
                                if let Some(Err(message)) = known_defects.as_ref() {
                                    p { class: "field-error", "Could not load defects: {message}" }
                                } else if let Some(Ok(list)) = known_defects.as_ref() {
                                    if list.is_empty() {
                                        p { class: "page-sub", "No defects recorded on this result." }
                                    }
                                    ul { class: "ndt-defects",
                                        for defect in list.iter() {
                                            li { key: "{defect.id}",
                                                "{defect.defect_type} · {defect.location}"
                                                if let Some(length) = defect.length {
                                                    " · {length}"
                                                    if let Some(unit) = defect.unit.clone() { " {unit}" }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    p { class: "page-sub", "Loading defects." }
                                }
                            }
                        } else {
                            p { class: "page-sub", "No attempt recorded for this method yet." }
                        }

                        h3 { "Append attempt" }
                        div { class: "ndt-form-grid",
                            div { class: "field",
                                label { "Report no" }
                                input {
                                    class: "inp",
                                    value: "{report_no}",
                                    placeholder: if result() == InspectionResult::Accept { "Required for Accept" } else { "Optional" },
                                    oninput: move |event| report_no.set(event.value()),
                                }
                                if let Some(message) = form_errors.get("reportNo") {
                                    p { class: "field-error", "{message}" }
                                }
                            }
                            div { class: "field",
                                label { "Inspection date" }
                                crate::ui::DateField {
                                    value: report_date(),
                                    on_change: move |next: String| report_date.set(next),
                                }
                                if let Some(message) = form_errors.get("inspectionDate") {
                                    p { class: "field-error", "{message}" }
                                }
                            }
                            div { class: "field",
                                label { "Result" }
                                crate::ui::Select {
                                    value: format!("{:?}", result()),
                                    options: vec![
                                        ("Accept".to_string(), "Accept".to_string()),
                                        ("Reject".to_string(), "Reject".to_string()),
                                        ("Repair".to_string(), "Repair".to_string()),
                                        ("Rework".to_string(), "Rework".to_string()),
                                    ],
                                    on_change: move |next: String| {
                                        result.set(match next.as_str() {
                                            "Reject" => InspectionResult::Reject,
                                            "Repair" => InspectionResult::Repair,
                                            "Rework" => InspectionResult::Rework,
                                            _ => InspectionResult::Accept,
                                        });
                                    },
                                }
                            }
                            div { class: "field",
                                label { "Technician" }
                                input {
                                    class: "inp",
                                    value: "{inspector}",
                                    oninput: move |event| inspector.set(event.value()),
                                }
                            }
                            div { class: "field",
                                label { "Acceptance standard" }
                                input {
                                    class: "inp",
                                    value: "{standard}",
                                    placeholder: "ASME IX / AWS D1.1",
                                    oninput: move |event| standard.set(event.value()),
                                }
                                if let Some(message) = form_errors.get("acceptanceStandard") {
                                    p { class: "field-error", "{message}" }
                                }
                            }
                            div { class: "field",
                                label { "Acceptance clause" }
                                input {
                                    class: "inp",
                                    value: "{clause}",
                                    placeholder: "QW-191 / Table 6.2",
                                    oninput: move |event| clause.set(event.value()),
                                }
                                if let Some(message) = form_errors.get("acceptanceClause") {
                                    p { class: "field-error", "{message}" }
                                }
                            }
                        }
                        div { class: "field",
                            label { "Notes" }
                            input {
                                class: "inp",
                                value: "{notes}",
                                oninput: move |event| notes.set(event.value()),
                            }
                        }

                        h3 { "Defects" }
                        if defects().is_empty() {
                            p { class: "page-sub", "No defect added to this attempt." }
                        } else {
                            ul { class: "ndt-defects",
                                for (index, defect) in defects().iter().enumerate() {
                                    li { key: "{index}",
                                        "{defect.defect_type} · {defect.location}"
                                        if let Some(length) = defect.length {
                                            " · {length}"
                                            if let Some(unit) = defect.unit.clone() { " {unit}" }
                                        }
                                        button {
                                            class: "btn ghost sm",
                                            r#type: "button",
                                            onclick: move |_| { defects.write().remove(index); },
                                            "Remove"
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "ndt-defect-row",
                            input { class: "inp", placeholder: "Defect type", value: "{defect_type}", oninput: move |event| defect_type.set(event.value()) }
                            input { class: "inp", placeholder: "Location", value: "{defect_location}", oninput: move |event| defect_location.set(event.value()) }
                            input { class: "inp", placeholder: "Length", value: "{defect_length}", oninput: move |event| defect_length.set(event.value()) }
                            input { class: "inp", placeholder: "Unit", value: "{defect_unit}", oninput: move |event| defect_unit.set(event.value()) }
                            button { class: "btn sm", r#type: "button", onclick: add_defect, "Add" }
                        }
                        if let Some(message) = defect_message {
                            p { class: "field-error", "{message}" }
                        }

                        if !attempts.is_empty() {
                            h3 { "Attempts on this method" }
                            ul { class: "ndt-history",
                                for attempt in attempts.iter() {
                                    li { key: "{attempt.id}",
                                        {date_text(attempt.inspection_date)} " · "
                                        {report_text(attempt.report_no.clone())} " · "
                                        {result_label(attempt.result)}
                                        if let Some(name) = attempt.inspector.clone() { " · {name}" }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "dialog-actions",
                    if let Some(action) = discard() {
                        span { class: "draft-discard-message", role: "alert",
                            if action == DraftExit::Close { "Close and discard the unsaved report?" }
                            else { "Changing method will discard the current report draft." }
                        }
                        button { class: "btn", disabled: busy(), onclick: move |_| discard.set(None), "Keep editing" }
                        button {
                            class: "btn danger-solid", disabled: busy(),
                            onclick: move |_| {
                                if busy() { return; }
                                discard.set(None);
                                match action {
                                    DraftExit::Close => on_close.call(()),
                                    DraftExit::Method(next) => {
                                        report_date.set(crate::today::local_today().format("%Y-%m-%d").to_string());
                                        method.set(next);
                                    }
                                }
                            },
                            "Discard draft"
                        }
                    } else {
                        button { class: "btn", disabled: busy(), onclick: move |_| request_exit.call(DraftExit::Close), "Cancel" }
                        button {
                            class: "btn primary",
                            disabled: busy() || loading() || load_error.read().is_some(),
                            onclick: submit,
                            if busy() { "Saving…" } else { "Save report" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn row(values: &[(&str, &str)]) -> DataControlRowDto {
        DataControlRowDto {
            report_versions: Default::default(),
            weld_map_id: 1,
            drawing_no: "D-1".into(),
            joint_no: "J-1".into(),
            version: 1,
            values: values
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    #[test]
    fn the_default_method_is_the_first_required_one() {
        assert_eq!(default_method(&row(&[])), InspectionMethod::UT);
        assert_eq!(
            default_method(&row(&[("rtFlag", "x")])),
            InspectionMethod::RT
        );
        assert_eq!(
            default_method(&row(&[("pautFlag", "x"), ("mtFlag", "x")])),
            InspectionMethod::PAUT
        );
    }

    #[test]
    fn ut_is_required_when_either_ut_or_lamination_is_flagged() {
        assert!(required(&row(&[("utFlag", "x")]), InspectionMethod::UT));
        assert!(required(&row(&[("lamFlag", "x")]), InspectionMethod::UT));
        assert!(!required(&row(&[]), InspectionMethod::UT));
        assert!(required(&row(&[("mtagFlag", "x")]), InspectionMethod::MTAG));
    }

    #[test]
    fn an_empty_date_or_report_reads_as_absent() {
        assert_eq!(date_text(None), "—");
        assert_eq!(
            date_text(NaiveDate::from_ymd_opt(2026, 12, 3)),
            "2026-12-03"
        );
        assert_eq!(report_text(None), "no report");
        assert_eq!(report_text(Some("UT-1".into())), "UT-1");
    }

    #[test]
    fn dates_accept_the_field_and_the_excel_shape() {
        assert_eq!(
            parse_date("2026-12-03"),
            NaiveDate::from_ymd_opt(2026, 12, 3)
        );
        assert_eq!(
            parse_date("03/12/2026"),
            NaiveDate::from_ymd_opt(2026, 12, 3)
        );
        assert_eq!(parse_date("not a date"), None);
    }

    #[test]
    fn a_negative_measurement_is_refused() {
        let mut errors = BTreeMap::new();
        assert_eq!(parse_optional_number("-1", "length", &mut errors), None);
        assert!(errors.contains_key("length"));
    }
}
