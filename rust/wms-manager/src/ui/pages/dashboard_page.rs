use super::super::*;

#[component]
pub(crate) fn DashboardPage(
    status: Option<core::StatusOutput>,
    config: ManagerConfig,
    health: Option<(bool, Option<u128>)>,
    machine: Option<MachineHealth>,
    stats: Option<core::DashboardStats>,
    can_view: bool,
    can_control: bool,
    busy: Option<&'static str>,
    on_refresh: EventHandler<()>,
    on_start: EventHandler<()>,
    on_stop: EventHandler<()>,
    on_restart: EventHandler<()>,
    on_pg_start: EventHandler<()>,
    on_pg_stop: EventHandler<()>,
) -> Element {
    if !can_view {
        return rsx! {
            PageHead {
                title: "Dashboard",
                sub: Some("Server status and controls".into()),
            }
            Forbidden {
                title: "This screen needs the dashboard.view permission.",
                detail: Some(
                    "Your manager roles do not grant it; ask a SuperAdmin to assign it.".into(),
                ),
            }
        };
    }

    // The meta lines are plain strings: rsx children interpolate identifiers,
    // not format argument lists.
    let health_timeout_text = format!("{} ms", config.server.health_timeout_ms);
    let pg_status = status.as_ref().map(|value| value.postgres.clone());
    let unavailable_text = stats
        .as_ref()
        .map(|dashboard| dashboard.unavailable.join(", "))
        .unwrap_or_default();
    let memory_percent = machine.as_ref().and_then(|health| {
        match (health.memory_used_bytes, health.memory_total_bytes) {
            (Some(used), Some(total)) if total > 0 => Some(100.0 * used as f64 / total as f64),
            _ => None,
        }
    });
    let db_text = format!(
        "{}:{}/{} — as user {}",
        config.postgres.host,
        config.postgres.port,
        config.postgres.database,
        config.postgres.username
    );

    let Some(value) = status else {
        return rsx! {
            PageHead {
                title: "Dashboard",
                sub: Some("Server status and controls".into()),
                button { class: "btn", disabled: true, "Loading…" }
            }
            Skeleton { rows: 4 }
        };
    };

    // The four facts. Numbers stay ordinary ink; the state lives in the pill
    // (AGENTS: stat numbers are never coloured by state).
    let (process_value, process_pill, process_note) = if value.process_alive && value.process_owned
    {
        let pid = value.process.as_ref().map(|state| state.pid);
        (
            "Running".to_string(),
            Some((PillTone::Ok, "Owned".to_string())),
            match pid {
                Some(pid) => format!("PID {pid} — lives with this window"),
                None => "Owned by this manager".to_string(),
            },
        )
    } else if value.process_alive {
        (
            "Running".to_string(),
            Some((PillTone::Warn, "Foreign".to_string())),
            "A process is alive but was not started by this manager".to_string(),
        )
    } else if value.process.is_some() {
        (
            "Stopped".to_string(),
            None,
            format!(
                "Recorded PID {} is gone",
                value.process.as_ref().map(|state| state.pid).unwrap_or(0)
            ),
        )
    } else {
        (
            "Not started".to_string(),
            None,
            "No process recorded".to_string(),
        )
    };

    let (api_value, api_pill, api_note) = match health {
        None => (
            "—".to_string(),
            None,
            format!("Probing {}", config.server.api_url),
        ),
        Some((true, Some(ms))) => (
            "Up".to_string(),
            Some((PillTone::Ok, "Healthy".to_string())),
            format!("{} · {ms} ms", config.server.api_url),
        ),
        Some((true, None)) => (
            "Up".to_string(),
            Some((PillTone::Ok, "Healthy".to_string())),
            config.server.api_url.clone(),
        ),
        Some((false, _)) => (
            "Down".to_string(),
            Some((PillTone::Bad, "No answer".to_string())),
            format!("{} does not answer /healthz", config.server.api_url),
        ),
    };

    let (pg_value, pg_pill, pg_note) = if !value.postgres.exists {
        (
            "Missing".to_string(),
            Some((PillTone::Bad, "Not installed".to_string())),
            format!(
                "Service \"{}\" does not exist on this machine",
                value.postgres.name
            ),
        )
    } else if value.postgres.running {
        (
            "Running".to_string(),
            Some((PillTone::Ok, "Service up".to_string())),
            value.postgres.name.clone(),
        )
    } else {
        (
            "Stopped".to_string(),
            Some((PillTone::Warn, "Service down".to_string())),
            value.postgres.name.clone(),
        )
    };

    let (cfg_value, cfg_pill, cfg_note) = if value.config_valid && value.executable_found {
        (
            "Valid".to_string(),
            Some((PillTone::Ok, "Ready".to_string())),
            format!("v{}", config.version),
        )
    } else if !value.executable_found {
        (
            "Incomplete".to_string(),
            Some((PillTone::Warn, "Executable missing".to_string())),
            "Set the server path in Settings".to_string(),
        )
    } else {
        (
            "Invalid".to_string(),
            Some((PillTone::Bad, "Rejected".to_string())),
            "Open Settings to fix it".to_string(),
        )
    };

    let process_line = value.process.as_ref().map(|state| {
        format!(
            "PID {} started {}",
            state.pid,
            fmt_unix(state.started_at_unix)
        )
    });

    rsx! {
        PageHead {
            title: "Dashboard",
            sub: Some("Server status and controls".into()),
            button {
                class: "btn",
                disabled: busy.is_some(),
                onclick: move |_| on_refresh.call(()),
                "Refresh"
            }
        }

        div { class: "stats",
            StatCard { label: "Server process", value: process_value, pill: process_pill, note: Some(process_note) }
            StatCard { label: "API health".to_string(), value: api_value, pill: api_pill, note: Some(api_note) }
            StatCard { label: "PostgreSQL".to_string(), value: pg_value, pill: pg_pill, note: Some(pg_note) }
            StatCard { label: "Configuration".to_string(), value: cfg_value, pill: cfg_pill, note: Some(cfg_note) }
        }

        div { class: "stats",
            if let Some(ref health) = machine {
                StatCard {
                    label: "CPU".to_string(),
                    value: health.cpu_percent.map(|value| format!("{value:.1}%")).unwrap_or_else(|| "—".into()),
                    pill: None,
                    note: Some("Two samples, 300 ms apart".into()),
                }
                StatCard {
                    label: "Memory".to_string(),
                    value: match (health.memory_used_bytes, health.memory_total_bytes) {
                        (Some(used), Some(total)) => format!("{:.1} / {:.1} GiB", wms_core::manager::gib(used), wms_core::manager::gib(total)),
                        _ => "—".into(),
                    },
                    pill: None,
                    note: Some("Physical memory".into()),
                }
                StatCard {
                    label: "Fixed drives".to_string(),
                    value: health.disks.len().to_string(),
                    pill: None,
                    note: health.disks.first().map(|disk| format!("{}: {:.1}% used", disk.name, disk.percent)),
                }
                div { class: "meter-grid",
                MeterBar { label: "CPU".to_string(), value: health.cpu_percent, hint: None }
                MeterBar { label: "RAM".to_string(), value: memory_percent, hint: match (health.memory_used_bytes, health.memory_total_bytes) {
                    (Some(used), Some(total)) => Some(format!("{:.1} / {:.1} GiB", wms_core::manager::gib(used), wms_core::manager::gib(total))),
                    _ => None,
                } }
                for disk in health.disks.iter() {
                    MeterBar { label: disk.name.clone(), value: Some(disk.percent), hint: Some(format!("{:.1} / {:.1} GiB", wms_core::manager::gib(disk.used_bytes), wms_core::manager::gib(disk.total_bytes))) }
                }
                if !health.administrator { p { class: "muted small", "Chạy không có quyền Administrator: không thể điều khiển dịch vụ." } }
                }
            }
        }

        if let Some(ref dashboard) = stats {
            div { class: "stats",
                StatCard { label: "Projects".to_string(), value: dashboard.projects.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Members".to_string(), value: dashboard.members.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "App accounts".to_string(), value: dashboard.app_users.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: dashboard.active_users.map(|n| format!("{n} active")).or(Some("Company-wide".into())) }
                StatCard { label: "Welders".to_string(), value: dashboard.welders.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: Some("Company-wide".into()) }
                StatCard { label: "Items".to_string(), value: dashboard.items.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Welds".to_string(), value: dashboard.welds.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Drawings".to_string(), value: dashboard.drawings.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "NDT".to_string(), value: dashboard.ndt.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
                StatCard { label: "Open NDT punch".to_string(), value: dashboard.open_punch.map(|n| n.to_string()).unwrap_or_else(|| "—".into()), pill: None, note: None }
            }
            if !dashboard.unavailable.is_empty() {
                p { class: "alert alert-warn", "Không đọc được: {unavailable_text}" }
            }
            div { class: "grid3",
                Card { title: "Ghi nhận hoạt động".to_string(), hint: Some("14 ngày qua".into()),
                    TrendChart { label: "Audit".to_string(), points: dashboard.audit_series.iter().map(|point| (point.day.format("%d/%m").to_string(), point.count)).collect(), error: None }
                }
                Card { title: "Mối hàn".to_string(), hint: Some("14 ngày qua".into()),
                    TrendChart { label: "Welds".to_string(), points: dashboard.weld_series.iter().map(|point| (point.day.format("%d/%m").to_string(), point.count)).collect(), error: None }
                }
                Card { title: "Đăng nhập app".to_string(), hint: Some("14 ngày qua".into()),
                    TrendChart { label: "Sign-ins".to_string(), points: dashboard.sign_in_series.iter().map(|point| (point.day.format("%d/%m").to_string(), point.count)).collect(), error: None }
                }
            }
            div { class: "grid2",
                Card { title: "Dự án đang sử dụng".to_string(), flush: true,
                    if dashboard.active_projects.is_empty() {
                        p { class: "muted", "Chưa có mối hàn nào 14 ngày qua." }
                    } else {
                        Table {
                            columns: vec!["Dự án".to_string(), "Tên".to_string(), "Mối hàn".to_string()],
                            rows: dashboard.active_projects.iter().map(|project| Row::new(&project.code, vec![Cell::mono(&project.code), Cell::text(&project.name), Cell::num(project.welds.to_string())])).collect(),
                        }
                    }
                }
                Card { title: "Đăng nhập thất bại gần đây".to_string(), flush: true,
                    if dashboard.failed_sign_ins.is_empty() {
                        p { class: "muted", "Không có lần thử nào thất bại được ghi nhận." }
                    } else {
                        Table {
                            columns: vec!["Ai".to_string(), "Vì sao".to_string(), "Lúc".to_string()],
                            rows: dashboard.failed_sign_ins.iter().map(|entry| Row::new(format!("{}-{}", entry.who, entry.at), vec![Cell::mono(&entry.who), Cell::text(&entry.reason), Cell::text(entry.at.format("%d/%m %H:%M:%S").to_string())])).collect(),
                        }
                    }
                }
            }
        }

        div { class: "grid2",
            Card {
                title: "Server control".to_string(),
                hint: Some("Start from here keeps the server owned by this window: closing the window stops it. The CLI's start/restart run detached instead.".into()),
                if can_control {
                    div { class: "card-actions",
                        button {
                            class: "btn primary",
                            disabled: busy.is_some(),
                            onclick: move |_| on_start.call(()),
                            "Start server"
                        }
                        button {
                            class: "btn",
                            disabled: busy.is_some(),
                            onclick: move |_| on_stop.call(()),
                            "Stop…"
                        }
                        button {
                            class: "btn",
                            disabled: busy.is_some(),
                            onclick: move |_| on_restart.call(()),
                            "Restart…"
                        }
                        if can_control {
                            if let Some(ref pg) = pg_status {
                                if pg.running {
                                    button {
                                        class: "btn ghost sm",
                                        disabled: busy.is_some(),
                                        onclick: move |_| on_pg_stop.call(()),
                                        "Tắt PostgreSQL…"
                                    }
                                } else {
                                    button {
                                        class: "btn ghost sm",
                                        disabled: busy.is_some(),
                                        onclick: move |_| on_pg_start.call(()),
                                        "Bật PostgreSQL"
                                    }
                                }
                            }
                        }
                    }
                    p { class: "field-hint",
                        "Stop and restart ask for confirmation first. Starting an already-managed server answers \"already managed\" instead of launching a second process."
                    }
                } else {
                    EmptyState {
                        title: "Server control is not available".to_string(),
                        detail: Some("Your account does not have the servers.control permission.".into()),
                    }
                }
            }

            Card {
                title: "Status detail".to_string(),
                flush: true,
                div { class: "card-body",
                    div { class: "kv",
                        dt { "Executable" }
                        dd { "{config.server.executable.display()}" }
                        dt { "API URL" }
                        dd { "{config.server.api_url}" }
                        if let Some(directory) = &config.server.working_directory {
                            dt { "Working directory" }
                            dd { "{directory.display()}" }
                        }
                        if !config.server.extra_args.is_empty() {
                            dt { "Extra arguments" }
                            dd { "{describe_extra_args(&config.server.extra_args)}" }
                        }
                        dt { "Log path" }
                        dd { "{config.server.log_path.display()}" }
                        dt { "Health timeout" }
                        dd { "{health_timeout_text}" }
                        dt { "PostgreSQL service" }
                        dd { "{value.postgres.name}" }
                        dt { "Database" }
                        dd { "{db_text}" }
                        if let Some(pgdata) = &config.postgres.data_directory {
                            dt { "PGDATA" }
                            dd { "{pgdata.display()}" }
                        }
                        dt { "Backup directory" }
                        dd { "{config.backup.directory.display()}" }
                        if let Some(line) = process_line {
                            dt { "Recorded process" }
                            dd { "{line}" }
                        }
                    }
                }
            }
        }
    }
}
