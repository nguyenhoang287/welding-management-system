use super::super::*;

#[component]
pub(crate) fn AuditPage(
    entries: Vec<core::AuditEntry>,
    audit_page: Option<core::AdminAuditPage>,
    loaded: bool,
    can_view: bool,
    on_reload: EventHandler<()>,
    on_search_audit: EventHandler<(String, u32)>,
    is_sqlite: bool,
    ws_page: Option<core::WorkspaceAuditPage>,
    ws_loaded: bool,
    on_reload_ws: EventHandler<()>,
    on_search_ws: EventHandler<(String, String)>,
) -> Element {
    let mut audit_query_value = use_signal(String::new);
    let mut ws_entity_value = use_signal(String::new);
    let mut ws_query_value = use_signal(String::new);
    let audit_page_no_signal = use_signal(|| 1u32);
    if !can_view {
        return rsx! {
            PageHead {
                title: "Audit log",
                sub: Some("Append-only administration history".into()),
            }
            Forbidden {
                title: "This screen needs the audit.view permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    let rows: Vec<Row> = entries
        .iter()
        .map(|entry| {
            let cells = vec![
                Cell::text(fmt_utc(entry.created_at)),
                Cell::text(entry.actor_name.clone()),
                Cell::mono(entry.action.clone()),
                Cell::text(entry.target.clone().unwrap_or_else(|| "—".into())),
                Cell::wrapped(entry.detail.clone().unwrap_or_else(|| "—".into())),
            ];
            Row::new(entry.id.to_string(), cells)
        })
        .collect();

    // The application's own trail: what app accounts did to projects, roles
    // and accounts. Kept as a SEPARATE table — merging it with the manager
    // audit would invite reading one as the other, and they audit different
    // worlds (admin_* here, audit_log of the WMS application there).
    let ws_rows: Vec<Row> = ws_page
        .as_ref()
        .map(|page| {
            page.items
                .iter()
                .map(|entry| {
                    // No actor name means the write was made from a manager
                    // surface (this window or the admin panel), whose actors
                    // live outside app_user — say so instead of a blank cell.
                    let actor = entry
                        .actor_name
                        .clone()
                        .unwrap_or_else(|| "Manager (no app account)".into());
                    let cells = vec![
                        Cell::text(fmt_utc(entry.created_at)),
                        Cell::mono(entry.entity.clone()),
                        Cell::mono(entry.entity_id.clone()),
                        Cell::mono(entry.action.clone()),
                        Cell::text(actor),
                    ];
                    Row::new(entry.id.to_string(), cells)
                })
                .collect()
        })
        .unwrap_or_default();

    let pager = audit_page
        .clone()
        .map(|page| (page.page, page.page_count, page.total));
    rsx! {
        PageHead {
            title: "Audit log",
            sub: Some(format!(
                "Append-only administration history — the latest {AUDIT_LIMIT} entries per panel. Rows cannot be edited or deleted (database triggers refuse)."
            )),
            button {
                class: "btn",
                onclick: move |_| on_reload.call(()),
                "Refresh manager audit"
            }
        }

        div { class: "inline-form",
            TextInput {
                value: "{audit_query_value}",
                aria_label: Some("Search the panel audit trail".into()),
                placeholder: Some("Action / target / actor".into()),
                oninput: move |value| audit_query_value.set(value),
            }
            button {
                class: "btn",
                onclick: move |_| on_search_audit.call((audit_query_value(), audit_page_no_signal())),
                "Tìm"
            }
        }

        Card {
            title: "Manager entries".to_string(),
            hint: Some("This window's own history: sign-ins, configuration saves, server start/stop, backups.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 6 }
            } else if entries.is_empty() {
                EmptyState {
                    title: "No audit entries yet".to_string(),
                    detail: Some("Every sign-in, configuration save, server start/stop and backup lands here.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "When".into(),
                        "Actor".into(),
                        "Action".into(),
                        "Target".into(),
                        "Detail".into(),
                    ],
                    rows,
                    wide: true,
                }

            div { class: "btn-row",
                if let Some((page_current, page_last, total)) = pager {
                    button {
                        class: "btn btn-sm",
                        disabled: page_current <= 1,
                        onclick: move |_| on_search_audit.call((audit_query_value(), page_current - 1)),
                        "← Trước"
                    }
                    span { class: "muted small", "{total} hành động · trang {page_current}/{page_last}" }
                    button {
                        class: "btn btn-sm",
                        disabled: page_current >= page_last,
                        onclick: move |_| on_search_audit.call((audit_query_value(), page_current + 1)),
                        "Sau →"
                    }
                }
            }

            }
        }

        Card {
            title: "App audit (WMS application)".to_string(),
            hint: Some("What the application accounts did to projects, roles and accounts — a DIFFERENT trail from the manager panel above. A row without an actor was made by the Manager or the admin panel, not by an app account.".into()),
            actions: Some(rsx! {
                div { class: "inline-form",
                    select {
                        class: "inp",
                        "aria-label": "Entity",
                        value: ws_entity_value(),
                        onchange: move |event| ws_entity_value.set(event.value()),
                        option { value: "", "— mọi bảng —" }
                        option { value: "app_user", "app_user" }
                        option { value: "project", "project" }
                        option { value: "drawing", "drawing" }
                        option { value: "material", "material" }
                        option { value: "welder", "welder" }
                        option { value: "certificate", "certificate" }
                        option { value: "weld_map_row", "weld_map_row" }
            option { value: "qc_inspection", "qc_inspection" }
            option { value: "qc_inspection_result", "qc_inspection_result" }
            option { value: "qc_inspection_result_amendment", "qc_inspection_result_amendment" }
            option { value: "qc_repair", "qc_repair" }
            option { value: "qc_hold_event", "qc_hold_event" }
            option { value: "qc_job_approval", "qc_job_approval" }
            option { value: "data_control", "data_control" }
                    }
                    TextInput {
                        value: ws_query_value(),
                        aria_label: Some("Tìm trong nhật ký app".into()),
                        placeholder: Some("Tìm theo bản ghi / hành động…".into()),
                        oninput: move |value| ws_query_value.set(value),
                        onkeydown: move |event: dioxus::prelude::KeyboardEvent| {
                            if event.key() == Key::Enter {
                                on_search_ws.call((ws_entity_value(), ws_query_value()));
                            }
                        },
                    }
                    button {
                        class: "btn ghost sm",
                        onclick: move |_| on_search_ws.call((ws_entity_value(), ws_query_value())),
                        "Tìm"
                    }
                    button {
                        class: "btn ghost sm",
                        onclick: move |_| on_reload_ws.call(()),
                        "Refresh"
                    }
                }
            }),
            flush: true,
            if is_sqlite {
                ServerBanner {
                    tone: PillTone::Warn,
                    text: "Local SQLite mirror — changes do not affect the live application database.".to_string(),
                }
            }
            if !ws_loaded {
                Skeleton { rows: 6 }
            } else if let Some(page) = ws_page.as_ref().filter(|page| !page.items.is_empty()) {
                Table {
                    columns: vec![
                        "When".into(),
                        "Entity".into(),
                        "Entity id".into(),
                        "Action".into(),
                        "Actor".into(),
                    ],
                    rows: ws_rows,
                    wide: true,
                }
                p { class: "field-hint",
                    "Page {page.page}, showing {page.items.len()} of {page.total} entries. An empty actor means the change came from the Manager."
                }
            } else {
                EmptyState {
                    title: "No application audit entries yet".to_string(),
                    detail: Some("Membership, role and account changes made in the application (or through this manager) are recorded there.".into()),
                }
            }
        }
    }
}
