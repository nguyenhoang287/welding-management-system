//! Online-only Data Control workbook validation. Nothing is enqueued or saved.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, DataControlPreview, WmsApi};

const MAX_WORKBOOK_BYTES: u64 = 20 * 1024 * 1024;
const MAX_WORKBOOK_NAME_BYTES: usize = 255;
const DETAIL_PAGE_SIZE: usize = 50;

#[derive(Clone)]
enum PreviewState {
    Ready,
    Choosing,
    Checking(String),
    Passed(String, DataControlPreview),
    Refused(String, PreviewIssue),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewIssue {
    message: String,
    next_step: Option<&'static str>,
    rows: Vec<(String, String)>,
}

impl PreviewIssue {
    fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            next_step: None,
            rows: Vec::new(),
        }
    }

    fn with_next_step(mut self, next_step: &'static str) -> Self {
        self.next_step = Some(next_step);
        self
    }
}

fn preview_issue(failure: &ApiFailure) -> PreviewIssue {
    if failure.status() == Some(400)
        && let Some(reason) = failure
            .error()
            .and_then(|error| error.field_errors.get("file"))
    {
        return PreviewIssue::message(reason.clone()).with_next_step(
            "Open the file in Excel and address the problem above. Use an .xlsx copy that opens without a password and has a visible worksheet, then check again.",
        );
    }
    let message = match failure.status() {
        Some(401) => "Your session expired. Sign in again before checking a workbook.",
        Some(403) => {
            "You do not have access to check these fields. Ask your project administrator."
        }
        Some(413) => "The server refused the file. Choose an .xlsx workbook no larger than 20 MiB.",
        Some(422) => {
            if let Some(error) = failure.error() {
                let mut rows: Vec<_> = error
                    .row_errors
                    .iter()
                    .map(|(key, reason)| (key.clone(), reason.clone()))
                    .collect();
                rows.sort_by_key(|(row, _)| row.parse::<u32>().unwrap_or(u32::MAX));
                return PreviewIssue {
                    message: error.message.clone(),
                    next_step: Some(if rows.is_empty() {
                        "Correct the workbook, save it in Excel, and choose it again."
                    } else {
                        "Fix the listed Excel rows, save the workbook, and choose it again."
                    }),
                    rows,
                };
            }
            "The workbook could not be validated."
        }
        _ if failure.is_offline() => {
            "Workbook checking is online-only. Reconnect and choose the file again."
        }
        _ => "The server did not confirm the check. Try again or ask your WMS administrator.",
    };
    PreviewIssue::message(message)
}

fn check_workbook_name(name: &str) -> Result<(), PreviewIssue> {
    // Match the multipart client's limit before reading or uploading the file.
    if name.len() > MAX_WORKBOOK_NAME_BYTES {
        return Err(PreviewIssue::message(
            "The file name exceeds 255 bytes, including .xlsx. A name with accented characters can reach the limit sooner.",
        )
        .with_next_step("Shorten the file name, keep the .xlsx extension, and choose it again."));
    }
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err(PreviewIssue::message(
            "The file name contains unsupported characters.",
        )
        .with_next_step("Rename the workbook to a plain file name such as Data Control.xlsx, then choose it again."));
    }
    Ok(())
}

fn read_workbook(path: &Path, limit: u64) -> Result<Vec<u8>, PreviewIssue> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
    {
        return Err(PreviewIssue::message("Choose a regular Excel .xlsx file."));
    }
    let cannot_read = || {
        PreviewIssue::message("The selected file could not be read.").with_next_step(
            "Make sure the workbook is available on this computer, then choose it again.",
        )
    };
    if !path.metadata().map_err(|_| cannot_read())?.is_file() {
        return Err(PreviewIssue::message("Choose a regular Excel .xlsx file."));
    }
    let file = File::open(path).map_err(|_| cannot_read())?;
    let info = file.metadata().map_err(|_| cannot_read())?;
    if !info.is_file() {
        return Err(PreviewIssue::message("Choose a regular Excel .xlsx file."));
    }
    let too_large = || PreviewIssue::message("Choose an Excel .xlsx file no larger than 20 MiB.");
    if info.len() > limit {
        return Err(too_large());
    }
    // The file may grow after stat; never read more than the ceiling plus one.
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| cannot_read())?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    if bytes.is_empty() {
        return Err(PreviewIssue::message(
            "The workbook is empty. Save an Excel workbook with data and choose it again.",
        ));
    }
    Ok(bytes)
}

#[component]
pub(super) fn ExcelPreview(
    project_code: String,
    api: ReadSignal<Arc<WmsApi>>,
    on_close: EventHandler<()>,
) -> Element {
    let mut state = use_signal(|| PreviewState::Ready);
    let mut request_id = use_signal(|| 0u64);
    let mut detail_limit = use_signal(|| DETAIL_PAGE_SIZE);
    let close = EventHandler::new(move |()| {
        request_id += 1;
        on_close.call(());
    });
    let choosing = matches!(*state.read(), PreviewState::Choosing);
    let pick = {
        let code = project_code.clone();
        move |_| {
            if matches!(*state.peek(), PreviewState::Choosing) {
                return;
            }
            request_id += 1;
            let snapshot = request_id();
            detail_limit.set(DETAIL_PAGE_SIZE);
            state.set(PreviewState::Choosing);
            let (client, code) = (api.read().clone(), code.clone());
            spawn(async move {
                let selected = rfd::AsyncFileDialog::new()
                    .set_title("Select Data Control workbook")
                    .add_filter("Excel workbook", &["xlsx"])
                    .pick_file()
                    .await;
                if request_id() != snapshot {
                    return;
                }
                let Some(selected) = selected else {
                    state.set(PreviewState::Ready);
                    return;
                };
                let path = selected.path().to_path_buf();
                let file_name = crate::files::import_file_name(&path);
                if let Err(issue) = check_workbook_name(&file_name) {
                    state.set(PreviewState::Refused(file_name, issue));
                    return;
                }
                state.set(PreviewState::Checking(file_name.clone()));
                let bytes =
                    tokio::task::spawn_blocking(move || read_workbook(&path, MAX_WORKBOOK_BYTES))
                        .await;
                if request_id() != snapshot {
                    return;
                }
                let result = match bytes {
                    Ok(Ok(bytes)) => client
                        .preview_data_control(&code, &file_name, bytes)
                        .await
                        .map_err(|failure| preview_issue(&failure)),
                    Ok(Err(issue)) => Err(issue),
                    Err(_) => Err(PreviewIssue::message(
                        "The selected file could not be read.",
                    )),
                };
                if request_id() != snapshot {
                    return;
                }
                state.set(match result {
                    Ok(report) => PreviewState::Passed(file_name, report),
                    Err(issue) => PreviewState::Refused(file_name, issue),
                });
            });
        }
    };
    rsx! {
        div {
            class: "scrim",
            onclick: move |_| close.call(()),
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    close.call(());
                }
            },
            div {
                id: "data-control-workbook-panel",
                onmounted: move |_| crate::ui::focus_mounted_modal(
                    "data-control-workbook-panel", "#check-data-control-workbook"
                ),
                class: "dialog",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "Check Data Control workbook",
                "aria-describedby": "data-control-workbook-rules",
                tabindex: "-1",
                onclick: move |event| event.stop_propagation(),
                header {
                    div {
                        h2 { "Check Data Control workbook" }
                        p { class: "hint", "Project {project_code}" }
                    }
                    button { class: "btn sm", r#type: "button", onclick: move |_| close.call(()), "Close" }
                }
                div { class: "dialog-body",
                    div {
                        id: "data-control-workbook-rules",
                        p { "This checks your workbook online. No changes are saved." }
                        p { class: "hint", "Excel .xlsx only, up to 20 MiB. File name: up to 255 bytes, including .xlsx." }
                    }
                    {preview_details(state(), detail_limit(), EventHandler::new(move |()| {
                        detail_limit += DETAIL_PAGE_SIZE;
                    }))}
                }
                div { class: "dialog-actions",
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: choosing,
                        onclick: pick,
                        "Choose .xlsx"
                    }
                }
            }
        }
    }
}

// Render the result independently of the native file chooser. Both paths use
// the same server DTO/refusal values that the dialog gets after an upload.
fn preview_details(visible: PreviewState, limit: usize, on_more: EventHandler<()>) -> Element {
    let (items, available) = match &visible {
        PreviewState::Passed(_, report) => (
            report
                .warnings
                .iter()
                .take(limit)
                .cloned()
                .collect::<Vec<_>>(),
            report.warnings.len(),
        ),
        PreviewState::Refused(_, issue) => (
            issue
                .rows
                .iter()
                .take(limit)
                .map(|(row, reason)| format!("Excel row {row}: {reason}"))
                .collect::<Vec<_>>(),
            issue.rows.len(),
        ),
        _ => (Vec::new(), 0),
    };
    rsx! {
        match visible {
            PreviewState::Ready => rsx! {},
            PreviewState::Choosing => rsx! { p { role: "status", "Choose a workbook to check." } },
            PreviewState::Checking(name) => rsx! {
                p { role: "status", style: "overflow-wrap: anywhere", "Checking {name}..." }
            },
            PreviewState::Passed(name, report) => rsx! {
                div { role: "status",
                    h3 { "Workbook check passed" }
                    p { style: "overflow-wrap: anywhere", "{name}: {crate::ui::counted(report.row_count as usize, \"editable row\")} validated. No changes were saved." }
                }
                if !report.warnings.is_empty() {
                    div {
                        h3 { "{crate::ui::counted(report.warnings.len(), \"warning\")}" }
                        p { "Review these warnings before using the workbook." }
                    }
                }
            },
            PreviewState::Refused(name, issue) => rsx! {
                div { role: "alert",
                    h3 { "Workbook check failed" }
                    p { style: "overflow-wrap: anywhere", "{name}" }
                    p { "{issue.message}" }
                    if !issue.rows.is_empty() {
                        p { "{crate::ui::counted(issue.rows.len(), \"Excel row\")} with errors." }
                    }
                    p { "No rows were accepted and no changes were saved." }
                    if let Some(next_step) = issue.next_step {
                        p { "{next_step}" }
                    }
                }
            },
        }
        if !items.is_empty() {
            ul {
                style: "overflow-wrap: anywhere",
                for item in items { li { "{item}" } }
            }
        }
        if available > limit {
            p { "Showing {limit} of {available} details." }
            button {
                class: "btn sm",
                r#type: "button",
                onclick: move |_| on_more.call(()),
                "Show more"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_result_renders_server_counts_warnings_and_physical_row_refusals() {
        fn passed() -> Element {
            preview_details(
                PreviewState::Passed(
                    "test.xlsx".into(),
                    DataControlPreview {
                        row_count: 1,
                        warnings: vec!["Row 8: Read-only fields were ignored.".into()],
                    },
                ),
                DETAIL_PAGE_SIZE,
                EventHandler::new(|()| {}),
            )
        }
        fn failed() -> Element {
            let failure = ApiFailure::Api {
                status: 422,
                error: Box::new(
                    serde_json::from_value(serde_json::json!({
                        "code": "import_failed",
                        "message": "Fix the named rows.",
                        "rowErrors": { "9": "Cannot overwrite the shared report." }
                    }))
                    .unwrap(),
                ),
            };
            preview_details(
                PreviewState::Refused("mixed.xlsx".into(), preview_issue(&failure)),
                DETAIL_PAGE_SIZE,
                EventHandler::new(|()| {}),
            )
        }
        fn invalid_file() -> Element {
            let failure = ApiFailure::Api {
                status: 400,
                error: Box::new(
                    serde_json::from_value(serde_json::json!({
                        "code": "validation_failed",
                        "message": "Please fix the highlighted fields.",
                        "fieldErrors": { "file": "The workbook could not be opened." }
                    }))
                    .unwrap(),
                ),
            };
            preview_details(
                PreviewState::Refused("invalid.xlsx".into(), preview_issue(&failure)),
                DETAIL_PAGE_SIZE,
                EventHandler::new(|()| {}),
            )
        }
        fn texts(render: fn() -> Element) -> Vec<String> {
            use dioxus::dioxus_core::{DynamicNode, TemplateNode, VNode};

            // Mutation text edits omit static text that ships in the template.
            // Walk the actual rendered branches and include both kinds of text.
            fn collect(
                dom: &VirtualDom,
                vnode: &VNode,
                node: &TemplateNode,
                texts: &mut Vec<String>,
            ) {
                match node {
                    TemplateNode::Element { children, .. } => {
                        for child in *children {
                            collect(dom, vnode, child, texts);
                        }
                    }
                    TemplateNode::Text { text } => texts.push((*text).to_owned()),
                    TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                        DynamicNode::Text(text) => texts.push(text.value.clone()),
                        DynamicNode::Fragment(nodes) => {
                            for node in nodes {
                                for root in node.template.roots {
                                    collect(dom, node, root, texts);
                                }
                            }
                        }
                        DynamicNode::Placeholder(_) => {}
                        DynamicNode::Component(component) => {
                            let scope = component
                                .mounted_scope(*id, vnode, dom)
                                .expect("rendered component scope");
                            let node = scope.root_node();
                            for root in node.template.roots {
                                collect(dom, node, root, texts);
                            }
                        }
                    },
                }
            }

            let mut dom = VirtualDom::new(render);
            dom.rebuild_in_place();
            let node = dom.base_scope().root_node();
            let mut texts = Vec::new();
            for root in node.template.roots {
                collect(&dom, node, root, &mut texts);
            }
            texts
        }
        let success = texts(passed);
        assert!(
            success.contains(
                &"test.xlsx: 1 editable row validated. No changes were saved.".to_string()
            ),
            "{success:?}"
        );
        assert!(
            success.contains(&"Row 8: Read-only fields were ignored.".to_string()),
            "{success:?}"
        );
        assert!(success.contains(&"1 warning".to_string()), "{success:?}");
        let refusal = texts(failed);
        assert!(refusal.contains(&"mixed.xlsx".to_string()), "{refusal:?}");
        assert!(
            refusal.contains(&"1 Excel row with errors.".to_string()),
            "{refusal:?}"
        );
        assert!(
            refusal
                .iter()
                .any(|text| text.contains("Fix the listed Excel rows")),
            "{refusal:?}"
        );
        assert!(
            refusal.contains(&"Excel row 9: Cannot overwrite the shared report.".to_string()),
            "{refusal:?}"
        );
        assert!(
            !refusal.iter().any(|text| text.contains("validated")),
            "{refusal:?}"
        );
        let invalid = texts(invalid_file);
        assert!(
            invalid.contains(&"The workbook could not be opened.".to_string()),
            "{invalid:?}"
        );
        assert!(
            invalid.iter().any(
                |text| text.contains(".xlsx copy that opens without a password")
                    && text.contains("visible worksheet")
            ),
            "{invalid:?}"
        );
        assert!(
            invalid.contains(&"No rows were accepted and no changes were saved.".to_string()),
            "{invalid:?}"
        );
        assert!(
            !invalid
                .iter()
                .any(|text| text.contains("fix the highlighted fields")),
            "{invalid:?}"
        );
    }

    #[test]
    fn local_preflight_checks_name_type_and_byte_ceilings() {
        let maximum = format!("{}.xlsx", "\u{00e9}".repeat(125));
        assert_eq!(maximum.len(), MAX_WORKBOOK_NAME_BYTES);
        assert!(check_workbook_name(&maximum).is_ok());
        let too_long = format!("{}.xlsx", "\u{00e9}".repeat(126));
        let issue = check_workbook_name(&too_long).unwrap_err();
        assert!(issue.message.contains("255 bytes"));
        assert!(issue.next_step.unwrap().contains("Shorten the file name"));
        assert!(check_workbook_name("folder/report.xlsx").is_err());
        assert!(check_workbook_name("invalid\nreport.xlsx").is_err());
        let root = tempfile::tempdir().unwrap();
        let regular = root.path().join("test.XLSX");
        std::fs::write(&regular, b"abcd").unwrap();
        assert_eq!(read_workbook(&regular, 4).unwrap(), b"abcd");
        assert!(
            read_workbook(&regular, 3)
                .unwrap_err()
                .message
                .contains("20 MiB")
        );
        let empty = root.path().join("empty.xlsx");
        std::fs::write(&empty, []).unwrap();
        assert!(
            read_workbook(&empty, 4)
                .unwrap_err()
                .message
                .contains("empty")
        );
        let other = root.path().join("test.xlsm");
        std::fs::write(&other, b"abcd").unwrap();
        assert!(read_workbook(&other, 4).is_err());
        assert!(read_workbook(Path::new("relative.xlsx"), 4).is_err());
        let directory = root.path().join("folder.xlsx");
        std::fs::create_dir(&directory).unwrap();
        assert!(read_workbook(&directory, 4).is_err());
    }

    #[test]
    fn failure_keeps_original_excel_row_numbers_in_numeric_order() {
        let failure = ApiFailure::Api {
            status: 422,
            error: Box::new(
                serde_json::from_value(serde_json::json!({
                    "code": "import_failed",
                    "message": "Fix the named rows.",
                    "rowErrors": {"12": "No joint.", "3": "Bad date."}
                }))
                .unwrap(),
            ),
        };
        let issue = preview_issue(&failure);
        assert_eq!(issue.message, "Fix the named rows.");
        assert_eq!(
            issue.rows,
            [
                ("3".into(), "Bad date.".into()),
                ("12".into(), "No joint.".into())
            ]
        );
    }
}
