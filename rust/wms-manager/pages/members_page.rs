use super::super::*;

#[component]
pub(crate) fn MembersPage(
    is_sqlite: bool,
    can_manage: bool,
    projects: Vec<core::ProjectLite>,
    members: Vec<core::Membership>,
    user_projects: Vec<core::UserProject>,
    user_projects_loaded: bool,
    pick_users: Vec<core::AppUserLite>,
    pick_roles: Vec<core::AppRoleLite>,
    selected: Option<i64>,
    loaded: bool,
    members_loaded: bool,
    pickers_loaded: bool,
    busy: Option<&'static str>,
    on_select: EventHandler<i64>,
    on_select_user: EventHandler<i64>,
    on_assign: EventHandler<(i64, i64, i64)>,
    on_remove: EventHandler<(i64, i64)>,
    on_reload: EventHandler<()>,
) -> Element {
    let mut assign_open = use_signal(|| false);
    let mut assign_user = use_signal(|| None::<i64>);
    let mut assign_role = use_signal(|| None::<i64>);
    let mut assign_error = use_signal(|| None::<String>);
    let mut pending_remove = use_signal(|| None::<MemberRemove>);
    let mut member_tab = use_signal(|| 0u8);
    let mut user_select = use_signal(|| None::<i64>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Members",
                sub: Some("Who works on which project, and as what role".into()),
            }
            Forbidden {
                title: "This screen needs the members.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    // rsx bodies cannot hold `let`: everything the markup interpolates is
    // decided here, before the body.
    let selected_project = selected.and_then(|id| projects.iter().find(|p| p.id == id).cloned());
    let selected_code = selected_project
        .as_ref()
        .map(|project| project.code.clone())
        .unwrap_or_else(|| "—".into());
    let members_title = format!("Members of {selected_code}");
    // Only ACTIVE accounts take on new project work. The backend returns the
    // whole org on purpose (the accounts screen needs everyone); the picker
    // narrows it here, exactly as the assign dialog promises.
    let assignable: Vec<&core::AppUserLite> =
        pick_users.iter().filter(|user| user.is_active).collect();

    let member_rows: Vec<Row> = members
        .iter()
        .map(|member| {
            let for_remove = MemberRemove {
                user_id: member.user_id,
                username: member.username.clone(),
                project_id: selected.unwrap_or_default(),
                project_code: selected_project
                    .as_ref()
                    .map(|project| project.code.clone())
                    .unwrap_or_default(),
            };
            Row::new(
                member.user_id.to_string(),
                vec![
                    Cell::text(member.username.clone()),
                    Cell::text(member.display_name.clone()),
                    Cell::pill(PillTone::Info, member.role_name.clone()),
                    Cell::text(fmt_utc(member.created_at)),
                ],
            )
            .with_action(rsx! {
                button {
                    class: "btn ghost sm",
                    disabled: busy.is_some(),
                    onclick: move |_| pending_remove.set(Some(for_remove.clone())),
                    "Remove…"
                }
            })
        })
        .collect();

    let submit_assign = move |_| {
        assign_error.set(None);
        let Some(user_id) = assign_user() else {
            assign_error.set(Some("Choose an account to assign.".into()));
            return;
        };
        let Some(role_id) = assign_role() else {
            assign_error.set(Some("Choose a project role.".into()));
            return;
        };
        let Some(project_id) = selected else {
            assign_error.set(Some("Choose a project first.".into()));
            return;
        };
        on_assign.call((user_id, project_id, role_id));
        assign_open.set(false);
    };

    rsx! {
        PageHead {
            title: "Members",
            sub: Some("Project membership lives in the application database; a role change applies to the user's very next request.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
            button {
                class: "btn primary",
                disabled: busy.is_some() || selected.is_none() || !pickers_loaded,
                onclick: move |_| {
                    assign_error.set(None);
                    assign_user.set(None);
                    assign_role.set(None);
                    assign_open.set(true);
                },
                "Assign member…"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        div { class: "tabs",
            button { class: "tab", onclick: move |_| member_tab.set(0), "Theo dự án" }
            button { class: "tab", onclick: move |_| member_tab.set(1), "Theo người dùng" }
        }
        if member_tab() == 1 {
            Card {
                title: "Dự án của người dùng".to_string(),
                flush: true,
                div { class: "inline-form",
                    select {
                        class: "inp",
                        "aria-label": "User",
                        value: user_select().map(|id| id.to_string()).unwrap_or_default(),
                        onchange: move |event| {
                            if let Ok(id) = event.value().parse::<i64>() {
                                user_select.set(Some(id));
                                on_select_user.call(id);
                            }
                        },
                        option { value: "", "Chọn người dùng…" }
                        for user in pick_users.iter() {
                            option { value: "{user.id}", "{user.username} — {user.display_name}" }
                        }
                    }
                }
                if !user_projects_loaded {
                    Skeleton { rows: 3 }
                } else if user_projects.is_empty() {
                    p { class: "muted", "Người này chưa ở dự án nào." }
                } else {
                    Table {
                        columns: vec!["Dự án".to_string(), "Tên".to_string(), "Vai trò".to_string()],
                        rows: user_projects.iter().map(|project| Row::new(project.project_id.to_string(), vec![Cell::mono(&project.code), Cell::text(&project.name), Cell::text(&project.role_name)])).collect(),
                    }
                }
            }
        } else {
        Card {
            title: "Project".to_string(),
            hint: Some("Roles are per project: the same person can be an Operator here and a viewer elsewhere.".into()),
            if projects.is_empty() && loaded {
                EmptyState {
                    title: "No projects in this store".to_string(),
                    detail: Some("This manager assigns roles to projects that already exist in the WMS application — create the project there first.".into()),
                }
            } else {
                Field {
                    label: "Project".to_string(),
                    select {
                        class: "inp",
                        "aria-label": "Project",
                        value: selected.map(|id| id.to_string()).unwrap_or_default(),
                        onchange: move |event| {
                            if let Ok(id) = event.value().parse::<i64>() {
                                on_select.call(id);
                            }
                        },
                        if selected.is_none() {
                            option { value: "", disabled: true, "Choose a project…" }
                        }
                        for project in projects.iter() {
                            option {
                                key: "{project.id}",
                                value: "{project.id}",
                                selected: selected == Some(project.id),
                                "{project.code} — {project.name} ({project.member_count} members)"
                            }
                        }
                    }
                }
            }
        }

        }

        Card {
            title: members_title,
            hint: Some("Removing a member revokes every permission this project granted them, immediately.".into()),
            flush: true,
            if !members_loaded {
                Skeleton { rows: 4 }
            } else if members.is_empty() {
                EmptyState {
                    title: "No members in this project yet".to_string(),
                    detail: Some("Use \"Assign member…\" to give an application account a role on this project.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Username".into(),
                        "Display name".into(),
                        "Role".into(),
                        "Joined".into(),
                    ],
                    rows: member_rows,
                    wide: true,
                }
            }
        }

        if assign_open() {
            Dialog {
                title: format!("Assign a member to {selected_code}"),
                detail: Some("The chosen role applies immediately — no cache, no waiting.".into()),
                on_close: move |_| assign_open.set(false),
                children: rsx! {
                    if let Some(error) = assign_error() {
                        div { class: "banner bad", role: "alert",
                            span { class: "dot", "aria-hidden": "true" }
                            span { class: "banner-text", "{error}" }
                        }
                    }
                    if pickers_loaded {
                        Field {
                            label: "Account".to_string(),
                            hint: Some("Only active accounts can take new project work.".into()),
                            select {
                                class: "inp",
                                "aria-label": "Account",
                                value: assign_user().map(|id| id.to_string()).unwrap_or_default(),
                                onchange: move |event| assign_user.set(event.value().parse::<i64>().ok()),
                                if assign_user().is_none() {
                                    option { value: "", disabled: true, "Choose an account…" }
                                }
                                for user in assignable.iter() {
                                    option {
                                        key: "{user.id}",
                                        value: "{user.id}",
                                        selected: assign_user() == Some(user.id),
                                        "{user.username} — {user.display_name}"
                                    }
                                }
                            }
                        }
                        Field {
                            label: "Project role".to_string(),
                            hint: Some("Editing a role later changes every project that uses it.".into()),
                            select {
                                class: "inp",
                                "aria-label": "Project role",
                                value: assign_role().map(|id| id.to_string()).unwrap_or_default(),
                                onchange: move |event| assign_role.set(event.value().parse::<i64>().ok()),
                                if assign_role().is_none() {
                                    option { value: "", disabled: true, "Choose a role…" }
                                }
                                for role in pick_roles.iter() {
                                    option {
                                        key: "{role.id}",
                                        value: "{role.id}",
                                        selected: assign_role() == Some(role.id),
                                        "{role.name}"
                                    }
                                }
                            }
                        }
                        p { class: "field-hint",
                            "Assigning someone who is already a member CHANGES their role — the backend upserts, so there is no duplicate row to fear."
                        }
                    } else {
                        p { class: "field-hint", "Loading the account and role lists…" }
                    }
                },
                footer: Some(rsx! {
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: busy.is_some(),
                        onclick: move |_| assign_open.set(false),
                        "Cancel"
                    }
                    button {
                        class: "btn primary",
                        r#type: "button",
                        disabled: busy.is_some() || !pickers_loaded,
                        onclick: submit_assign,
                        if busy == Some("members.assign") { "Assigning…" } else { "Assign member" }
                    }
                }),
            }
        }

        ConfirmDialog {
            open: pending_remove().is_some(),
            title: match pending_remove() {
                Some(remove) => format!("Remove {} from {}", remove.username, remove.project_code),
                None => String::new(),
            },
            message: match pending_remove() {
                Some(remove) => format!(
                    "{} loses every permission {} granted them — their next request in that project is refused. Their account and their other projects are untouched.",
                    remove.username, remove.project_code
                ),
                None => String::new(),
            },
            confirm_label: "Remove member".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending_remove();
                pending_remove.set(None);
                if let Some(remove) = which {
                    on_remove.call((remove.user_id, remove.project_id));
                }
            },
            on_cancel: move |_| pending_remove.set(None),
        }
    }
}
