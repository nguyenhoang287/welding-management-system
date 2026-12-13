use super::super::*;

#[component]
pub(crate) fn BackupsPage(
    config: ManagerConfig,
    history: Vec<core::BackupRecord>,
    loaded: bool,
    can_manage: bool,
    busy: Option<&'static str>,
    on_create: EventHandler<(String, bool)>,
    on_restore: EventHandler<(String, String)>,
    on_verify: EventHandler<String>,
    on_reload: EventHandler<()>,
) -> Element {
    // Default to the configured database, with "wms_test" as the safe
    // fallback the CLI also uses — never silently default to production.
    let default_database = {
        let configured = config.postgres.database.trim().to_string();
        if configured.is_empty() {
            "wms_test".to_string()
        } else {
            configured
        }
    };
    let mut database = use_signal(move || default_database);
    let mut production_confirmed = use_signal(|| false);
    let mut restore_path = use_signal(String::new);
    let mut restore_target = use_signal(|| "wms_restore_check".to_string());
    let mut pending = use_signal(|| None::<BackupConfirm>);

    if !can_manage {
        return rsx! {
            PageHead {
                title: "Backups",
                sub: Some("Dump, verify and restore into a clone database".into()),
            }
            Forbidden {
                title: "This screen needs the backup.manage permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    // The production marker is the DATABASE NAME, exactly as the service
    // decides it — the UI must not invent a different rule.
    let is_production = database().eq_ignore_ascii_case("wms");

    let ask_create = move |_| {
        let name = database().trim().to_string();
        if is_production {
            pending.set(Some(BackupConfirm::ProductionBackup { database: name }));
        } else {
            on_create.call((name, false));
        }
    };

    let ask_restore = move |_| {
        let backup = restore_path().trim().to_string();
        let target = restore_target().trim().to_string();
        if backup.is_empty() || target.is_empty() {
            return;
        }
        pending.set(Some(BackupConfirm::Restore { backup, target }));
    };

    let confirm_open = pending().is_some();
    let (confirm_title, confirm_message, confirm_label) = match pending() {
        Some(BackupConfirm::ProductionBackup { database }) => (
            "Back up the production database".to_string(),
            format!(
                "This backs up the WPS files and a PostgreSQL dump of \"{database}\" — the live database. It can take minutes and holds locks while pg_dump runs."
            ),
            "Create production backup".to_string(),
        ),
        Some(BackupConfirm::Restore { backup, target }) => (
            "Restore into a clone database".to_string(),
            format!(
                "Manager will restore \"{backup}\" into a NEW database \"{target}\". New bundles also restore WPS files into a separate new store. The source is verified before restore. Production restore and live swap do not exist."
            ),
            "Restore clone".to_string(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let rows: Vec<Row> = history
        .iter()
        .map(|record| {
            let path = record.file_path.clone();
            let restore_path_value = path.clone();
            let cells = vec![
                Cell::text(fmt_utc(record.created_at)),
                Cell::text(record.database_name.clone()),
                Cell::num(fmt_bytes(record.size_bytes)),
                Cell::mono(format!(
                    "{}…",
                    &record.sha256[..record.sha256.len().min(16)]
                )),
                Cell::wrapped(record.file_path.clone()),
            ];
            Row::new(record.id.to_string(), cells).with_action(rsx! {
                div { class: "card-actions",
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| on_verify.call(path.clone()),
                        "Verify"
                    }
                    button {
                        class: "btn ghost sm",
                        disabled: busy.is_some(),
                        onclick: move |_| restore_path.set(restore_path_value.clone()),
                        "Use for restore"
                    }
                }
            })
        })
        .collect();

    rsx! {
        PageHead {
            title: "Backups",
            sub: Some("New backups include the database and its WPS files. Keep the whole backup folder.".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_reload.call(()),
                "Refresh history"
            }
        }

        div { class: "grid2",
            Card {
                title: "Create backup",
                hint: Some("WMS_FILE_ROOT must point at this database's WPS file store. Production backups need the config switch and confirmation.".into()),
                Field {
                    label: "Database name".to_string(),
                    hint: Some("ASCII letters, digits and underscore.".into()),
                    TextInput {
                        value: "{database}",
                        mono: true,
                        aria_label: Some("Database name".into()),
                        oninput: move |value| database.set(value),
                    }
                }
                if is_production {
                    div { class: "banner warn",
                        span { class: "dot", "aria-hidden": "true" }
                        span { class: "banner-text",
                            if config.backup.allow_production_backup {
                                "\"wms\" is the production database — the dump needs your confirmation."
                            } else {
                                "\"wms\" is the production database and allow_production_backup is OFF, so the service will refuse."
                            }
                        }
                    }
                    Checkbox {
                        label: "I confirm a production backup of this database".to_string(),
                        checked: production_confirmed(),
                        onchange: move |checked| production_confirmed.set(checked),
                    }
                }
                button {
                    class: if is_production { "btn danger-solid" } else { "btn primary" },
                    disabled: busy.is_some() || database().trim().is_empty(),
                    onclick: ask_create,
                    if busy == Some("backup") { "Creating backup…" } else { "Create backup" }
                }
            }

            Card {
                title: "Restore into a clone".to_string(),
                hint: Some("Only wms_restore_* targets are accepted. The source must be in this manager's history and its SHA-256 must match.".into()),
                Field {
                    label: "Backup file".to_string(),
                    hint: Some("Pick one from the history with \"Use for restore\" — the service refuses paths it did not record.".into()),
                    TextInput {
                        value: "{restore_path}",
                        mono: true,
                        aria_label: Some("Backup file".into()),
                        oninput: move |value| restore_path.set(value),
                    }
                }
                Field {
                    label: "Target clone database".to_string(),
                    hint: Some("Must start with wms_restore_ (e.g. wms_restore_check).".into()),
                    TextInput {
                        value: "{restore_target}",
                        mono: true,
                        aria_label: Some("Target clone database".into()),
                        oninput: move |value| restore_target.set(value),
                    }
                }
                button {
                    class: "btn danger-solid",
                    disabled: busy.is_some()
                        || restore_path().trim().is_empty()
                        || restore_target().trim().is_empty(),
                    onclick: ask_restore,
                    if busy == Some("restore") { "Restoring…" } else { "Restore clone" }
                }
                p { class: "field-hint",
                    "Restore requires a new database name and a PostgreSQL role with CREATEDB. If pg_restore fails, retry with another new name; WMS does not overwrite or delete a clone."
                }
            }
        }

        Card {
            title: "Backup history".to_string(),
            hint: Some("Recorded by this manager, newest first.".into()),
            actions: Some(rsx! {
                if busy == Some("verify") {
                    Spinner {}
                }
            }),
            flush: true,
            if !loaded {
                Skeleton { rows: 4 }
            } else if history.is_empty() {
                EmptyState {
                    title: "No backups recorded yet".to_string(),
                    detail: Some("Create one above; the file, its SHA-256 and its size are recorded here.".into()),
                }
            } else {
                Table {
                    columns: vec![
                        "Created".into(),
                        "Database".into(),
                        "Size".into(),
                        "SHA-256".into(),
                        "File".into(),
                    ],
                    rows,
                    wide: true,
                }
            }
        }
        ConfirmDialog {
            open: confirm_open,
            title: confirm_title,
            message: confirm_message,
            confirm_label,
            danger: true,
            busy: busy.is_some(),
            on_confirm: move |_| {
                let which = pending();
                pending.set(None);
                match which {
                    Some(BackupConfirm::ProductionBackup { database }) => {
                        on_create.call((database, true))
                    }
                    Some(BackupConfirm::Restore { backup, target }) => {
                        on_restore.call((backup, target))
                    }
                    None => {}
                }
            },
            on_cancel: move |_| pending.set(None),
        }
    }
}
