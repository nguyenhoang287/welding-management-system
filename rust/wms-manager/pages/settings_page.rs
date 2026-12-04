use super::super::*;

#[component]
pub(crate) fn SettingsPage(
    config: ManagerConfig,
    can_update: bool,
    busy: Option<&'static str>,
    on_save: EventHandler<ManagerConfig>,
) -> Element {
    // Drafts are strings because half the fields are numbers a person TYPES;
    // parsing happens at save, so a half-typed port is not an error while it
    // is being typed.
    let draft_seed = SettingsDraft::from_config(&config);
    let draft = use_signal(move || draft_seed);
    let mut save_error = use_signal(|| None::<String>);
    let current_config = config.clone();

    let save = move |_| {
        save_error.set(None);
        match build_config(&draft.read().clone(), &current_config) {
            Ok(next) => on_save.call(next),
            Err(message) => save_error.set(Some(message)),
        }
    };

    rsx! {
        PageHead {
            title: "Settings",
            sub: Some("Validated here before saving; the service validates again with the same rules.".into()),
            button {
                class: "btn primary",
                disabled: busy.is_some() || !can_update,
                onclick: save,
                if busy == Some("settings.save") { "Saving…" } else { "Save configuration" }
            }
        }

        if !can_update {
            Forbidden {
                title: "Saving needs the settings.update permission.",
                detail: Some("You can read the configuration; changes require the permission.".into()),
            }
        }
        if let Some(error) = save_error() {
            div { class: "banner bad", role: "alert",
                span { class: "dot", "aria-hidden": "true" }
                span { class: "banner-text", "{error}" }
            }
        }

        Card {
            title: "Server".to_string(),
            hint: Some("Where the server lives, how it is reached, and where its log goes.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Server executable",
                    value: draft().executable,
                    hint: Some("Absolute path to WMS.Server.exe (or a .dll run through dotnet)."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.executable = next),
                }
                SettingsInput {
                    label: "API URL",
                    value: draft().api_url,
                    hint: Some("Absolute http(s) URL the health probe calls (/healthz)."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.api_url = next),
                }
                SettingsInput {
                    label: "Working directory (optional)",
                    value: draft().working_directory,
                    hint: Some("The server resolves db/migrations relative to this directory."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.working_directory = next),
                }
                SettingsInput {
                    label: "Log path",
                    value: draft().log_path,
                    hint: Some("Absolute path; the process runs hidden, so this file is where output lands."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.log_path = next),
                }
                SettingsInput {
                    label: "Extra arguments",
                    value: draft().extra_args,
                    hint: Some("Space-separated (e.g. --urls http://127.0.0.1:5233). An argument containing a space cannot be expressed here."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.extra_args = next),
                }
                SettingsInput {
                    label: "Health timeout (ms)",
                    value: draft().health_timeout_ms,
                    hint: Some("500–30000."),
                    on_change: move |next| edit_draft(draft, move |d| d.health_timeout_ms = next),
                }
            }
        }

        Card {
            title: "PostgreSQL".to_string(),
            hint: Some("The connection pg_dump / pg_restore / psql receive explicitly — libpq's own fallback is the stale 5432 copy.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Windows service name",
                    value: draft().service_name,
                    on_change: move |next| edit_draft(draft, move |d| d.service_name = next),
                }
                SettingsInput {
                    label: "Host",
                    value: draft().db_host,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.db_host = next),
                }
                SettingsInput {
                    label: "Port",
                    value: draft().db_port,
                    hint: Some("The dev instance is 5433 (pgdata D:/pgdata-wms); 5432 is the stale copy."),
                    on_change: move |next| edit_draft(draft, move |d| d.db_port = next),
                }
                SettingsInput {
                    label: "Username",
                    value: draft().db_user,
                    on_change: move |next| edit_draft(draft, move |d| d.db_user = next),
                }
                SettingsInput {
                    label: "Database",
                    value: draft().db_name,
                    hint: Some("ASCII letters, digits and underscore; \"wms\" is production on a real host."),
                    on_change: move |next| edit_draft(draft, move |d| d.db_name = next),
                }
                SettingsInput {
                    label: "PGDATA (optional)",
                    value: draft().db_data_directory,
                    hint: Some("e.g. D:/pgdata-wms. The backup guard refuses a target inside it; empty disables that guard."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.db_data_directory = next),
                }
                SettingsInput {
                    label: "pg_dump path",
                    value: draft().pg_dump,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.pg_dump = next),
                }
                SettingsInput {
                    label: "pg_restore path",
                    value: draft().pg_restore,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.pg_restore = next),
                }
                SettingsInput {
                    label: "psql path",
                    value: draft().psql,
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.psql = next),
                }
            }
        }

        Card {
            title: "Backup".to_string(),
            hint: Some("Where dumps go, and whether a production backup is ever allowed.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Backup directory",
                    value: draft().backup_directory,
                    hint: Some("Absolute; must sit OUTSIDE PGDATA."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.backup_directory = next),
                }
            }
            Checkbox {
                label: "Allow production backups (still requires confirming each one)".to_string(),
                checked: draft().allow_production,
                onchange: move |checked| edit_draft(draft, move |d| d.allow_production = checked),
            }
        }

        Card {
            title: "Security".to_string(),
            hint: Some("Session lifetimes and where the .NET panel binds.".into()),
            div { class: "form-grid",
                SettingsInput {
                    label: "Session days",
                    value: draft().session_days,
                    hint: Some("1–90; used when \"remember\" is off."),
                    on_change: move |next| edit_draft(draft, move |d| d.session_days = next),
                }
                SettingsInput {
                    label: "Remember-me days",
                    value: draft().remember_days,
                    hint: Some("1–90; used when \"remember\" is on."),
                    on_change: move |next| edit_draft(draft, move |d| d.remember_days = next),
                }
                SettingsInput {
                    label: "Panel bind address",
                    value: draft().bind_address,
                    hint: Some("IPv4, e.g. 127.0.0.1."),
                    mono: true,
                    on_change: move |next| edit_draft(draft, move |d| d.bind_address = next),
                }
                SettingsInput {
                    label: "Panel port",
                    value: draft().admin_port,
                    hint: Some("The .NET panel port (5240)."),
                    on_change: move |next| edit_draft(draft, move |d| d.admin_port = next),
                }
            }
        }
    }
}
