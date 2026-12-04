use super::super::*;

#[component]
pub(crate) fn SessionsPage(
    is_sqlite: bool,
    has_sessions_view: bool,
    has_users_manage: bool,
    sessions: Vec<core::OperatorSession>,
    filter_name: Option<String>,
    loaded: bool,
    busy: Option<&'static str>,
    on_reload: EventHandler<()>,
    on_revoke: EventHandler<(i64, String)>,
    on_clear_filter: EventHandler<()>,
) -> Element {
    let mut pending_revoke = use_signal(|| None::<SessionRevoke>);

    if !has_sessions_view && !has_users_manage {
        return rsx! {
            PageHead {
                title: "Sessions",
                sub: Some("Live sessions of the application accounts".into()),
            }
            Forbidden {
                title: "This screen needs the sessions.view and users.manage permissions.",
                detail: Some(
                    "Your manager roles do not grant them; ask a SuperAdmin to assign them.".into(),
                ),
            }
        };
    }
    // The backend lists sessions behind users.manage, not sessions.view. A
    // viewer holding only sessions.view can still REVOKE (by id), but there
    // is no list to point at — say exactly that instead of a generic refusal.
    if !has_users_manage {
        return rsx! {
            PageHead {
                title: "Sessions",
                sub: Some("Live sessions of the application accounts".into()),
            }
            Forbidden {
                title: "Reading the live session list needs the users.manage permission.",
                detail: Some(
                    "You hold sessions.view, which is enough to revoke a session — but the backend refuses to LIST sessions without users.manage, so there is nothing to point at. Ask a SuperAdmin for users.manage.".to_string(),
                ),
            }
        };
    }

    let card_title = match &filter_name {
        Some(name) => format!("Live sessions of {name}"),
        None => "Live sessions".to_string(),
    };

    let session_rows: Vec<Row> = sessions
        .iter()
        .map(|session| {
            let for_revoke = SessionRevoke {
                id: session.id,
                username: session.username.clone(),
                device: session
                    .device_label
                    .clone()
                    .unwrap_or_else(|| "Unnamed device".into()),
            };
            Row::new(
                session.id.to_string(),
                vec![
                    Cell::text(session.username.clone()),
                    Cell::text(session.device_label.clone().unwrap_or_else(|| "—".into())),
                    Cell::text(fmt_utc(session.issued_at)),
                    Cell::text(
                        session
                            .last_used_at
                            .map(fmt_utc)
                            .unwrap_or_else(|| "Never".into()),
                    ),
                    Cell::text(fmt_utc(session.access_expires_at)),
                    Cell::text(fmt_utc(session.refresh_expires_at)),
                ],
            )
            .with_action(rsx! {
                button {
                    class: "btn ghost sm",
                    disabled: busy.is_some(),
                    onclick: move |_| pending_revoke.set(Some(for_revoke.clone())),
                    "Revoke…"
                }
            })
        })
        .collect();

    rsx! {
        PageHead {
            title: "Sessions",
            sub: Some("Live sessions of the application accounts — where each sign-in came from and how long it may live. Tokens and their hashes are never shown.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh"
            }
        }

        if is_sqlite {
            ServerBanner { tone: PillTone::Warn, text: SQLITE_MIRROR_TEXT.to_string() }
        }

        if let Some(name) = filter_name {
            ServerBanner {
                tone: PillTone::Info,
                text: format!("Showing sessions of {name} only — set from the App accounts screen."),
                action_label: Some("Clear filter".into()),
                on_action: move |_| on_clear_filter.call(()),
            }
        }

        Card {
            title: card_title,
            hint: Some("Revoking signs that device out immediately; the person signs in again. Expiry columns come from the session row itself.".into()),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if sessions.is_empty() {
                EmptyState {
                    title: "No live sessions".to_string(),
                    detail: Some("Sessions appear when an application account signs in — a revoked or expired one disappears from here.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "User".into(),
                        "Device".into(),
                        "Issued".into(),
                        "Last used".into(),
                        "Access expiry".into(),
                        "Refresh expiry".into(),
                    ],
                    rows: session_rows,
                    wide: true,
                }
            }
        }

        ConfirmDialog {
            open: pending_revoke().is_some(),
            title: match pending_revoke() {
                Some(revoke) => format!("Revoke {}'s session", revoke.username),
                None => String::new(),
            },
            message: match pending_revoke() {
                Some(revoke) => format!(
                    "The session on \"{}\" ends immediately — the application on that device is signed out and must sign in again.",
                    revoke.device
                ),
                None => String::new(),
            },
            confirm_label: "Revoke session".to_string(),
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending_revoke();
                pending_revoke.set(None);
                if let Some(revoke) = which {
                    on_revoke.call((revoke.id, revoke.username));
                }
            },
            on_cancel: move |_| pending_revoke.set(None),
        }
    }
}
