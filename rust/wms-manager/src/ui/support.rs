use std::collections::BTreeSet;
use std::path::PathBuf;

use dioxus::prelude::*;
use wms_core::manager::access;
use wms_core::manager::config::{
    BackupConfig, ManagerConfig, PostgresConfig, SecurityConfig, ServerConfig, parse_extra_args,
    validate_config,
};
use wms_core::security::AppRole;
use wms_core::security::project_permissions::{ALL_KEYS, group_of, is_reserved};
use wms_ui::{Field, TextInput};

use crate::core;

// ---------------------------------------------------------------------------
// Dashboard: the four facts, and the process controls.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Settings: a typed form, never a JSON textarea.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SettingsDraft {
    pub(super) executable: String,
    pub(super) working_directory: String,
    pub(super) extra_args: String,
    pub(super) api_url: String,
    pub(super) health_timeout_ms: String,
    pub(super) log_path: String,
    pub(super) service_name: String,
    pub(super) pg_dump: String,
    pub(super) pg_restore: String,
    pub(super) psql: String,
    pub(super) db_host: String,
    pub(super) db_port: String,
    pub(super) db_user: String,
    pub(super) db_name: String,
    pub(super) db_data_directory: String,
    pub(super) backup_directory: String,
    pub(super) allow_production: bool,
    pub(super) session_days: String,
    pub(super) remember_days: String,
    pub(super) bind_address: String,
    pub(super) admin_port: String,
}

impl SettingsDraft {
    pub(super) fn from_config(config: &ManagerConfig) -> Self {
        Self {
            executable: config.server.executable.to_string_lossy().into_owned(),
            working_directory: config
                .server
                .working_directory
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            extra_args: config.server.extra_args.join(" "),
            api_url: config.server.api_url.clone(),
            health_timeout_ms: config.server.health_timeout_ms.to_string(),
            log_path: config.server.log_path.to_string_lossy().into_owned(),
            service_name: config.postgres.service_name.clone(),
            pg_dump: config.postgres.pg_dump_path.to_string_lossy().into_owned(),
            pg_restore: config
                .postgres
                .pg_restore_path
                .to_string_lossy()
                .into_owned(),
            psql: config.postgres.psql_path.to_string_lossy().into_owned(),
            db_host: config.postgres.host.clone(),
            db_port: config.postgres.port.to_string(),
            db_user: config.postgres.username.clone(),
            db_name: config.postgres.database.clone(),
            db_data_directory: config
                .postgres
                .data_directory
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            backup_directory: config.backup.directory.to_string_lossy().into_owned(),
            allow_production: config.backup.allow_production_backup,
            session_days: config.security.session_days.to_string(),
            remember_days: config.security.remember_session_days.to_string(),
            bind_address: config.security.bind_address.clone(),
            admin_port: config.security.admin_port.to_string(),
        }
    }
}

/// Write one field of the draft under the signal's write guard.
pub(super) fn edit_draft(mut draft: Signal<SettingsDraft>, edit: impl FnOnce(&mut SettingsDraft)) {
    let mut guard = draft.write();
    edit(&mut guard);
}

/// One row of the settings form: the label, the mono flag when the value is a
/// path or URL, and the write-back. A helper rather than twenty near-identical
/// Field blocks, so no row drifts.
#[component]
pub(super) fn SettingsInput(
    label: &'static str,
    value: String,
    hint: Option<&'static str>,
    on_change: EventHandler<String>,
    #[props(default = false)] mono: bool,
    #[props(default = false)] password: bool,
) -> Element {
    rsx! {
        Field {
            label: label.to_string(),
            hint: hint.map(str::to_string),
            TextInput {
                value: "{value}",
                mono,
                password,
                aria_label: Some(label.to_string()),
                oninput: move |next| on_change.call(next),
            }
        }
    }
}

/// Draft -> typed config. Parse errors name the FIELD, because "invalid
/// configuration" next to twenty fields tells nobody anything.
pub(super) fn build_config(
    draft: &SettingsDraft,
    current: &ManagerConfig,
) -> Result<ManagerConfig, String> {
    fn trimmed(value: &str) -> String {
        value.trim().to_string()
    }

    fn optional_path(value: &str) -> Option<PathBuf> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }

    fn parse_number(value: &str, field: &str, min: i64, max: i64) -> Result<i64, String> {
        let parsed = value
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("{field} must be a whole number."))?;
        if (min..=max).contains(&parsed) {
            Ok(parsed)
        } else {
            Err(format!("{field} must be between {min} and {max}."))
        }
    }

    let health_timeout_ms = parse_number(&draft.health_timeout_ms, "Health timeout", 500, 30_000)?;
    let db_port = parse_number(&draft.db_port, "Port", 1, 65_535)?;
    let session_days = parse_number(&draft.session_days, "Session days", 1, 90)?;
    let remember_days = parse_number(&draft.remember_days, "Remember-me days", 1, 90)?;
    let admin_port = parse_number(&draft.admin_port, "Panel port", 1, 65_535)?;

    let config = ManagerConfig {
        version: current.version,
        server: ServerConfig {
            executable: PathBuf::from(trimmed(&draft.executable)),
            working_directory: optional_path(&draft.working_directory),
            // The same allow-list the panel backend enforces on save. Quoted
            // values stay one argv item, and --migrate/--create-admin/--password
            // are refused before a process can be launched with them.
            extra_args: parse_extra_args(&draft.extra_args)
                .map_err(|error| format!("ExtraArgs: {error}"))?,
            api_url: trimmed(&draft.api_url),
            health_timeout_ms: health_timeout_ms as u64,
            log_path: PathBuf::from(trimmed(&draft.log_path)),
            // auto_start is serialization-only (the manager never starts a
            // server on its own); keeping the field but not the control
            // avoids a checkbox that would do nothing.
            auto_start: current.server.auto_start,
        },
        postgres: PostgresConfig {
            service_name: trimmed(&draft.service_name),
            pg_dump_path: PathBuf::from(trimmed(&draft.pg_dump)),
            pg_restore_path: PathBuf::from(trimmed(&draft.pg_restore)),
            psql_path: PathBuf::from(trimmed(&draft.psql)),
            host: trimmed(&draft.db_host),
            port: db_port as u16,
            username: trimmed(&draft.db_user),
            database: trimmed(&draft.db_name),
            data_directory: optional_path(&draft.db_data_directory),
        },
        backup: BackupConfig {
            directory: PathBuf::from(trimmed(&draft.backup_directory)),
            allow_production_backup: draft.allow_production,
        },
        security: SecurityConfig {
            session_days,
            remember_session_days: remember_days,
            bind_address: trimmed(&draft.bind_address),
            admin_port: admin_port as u16,
        },
    };

    // The same validation the service will run on save, with the same PGDATA
    // guard — failing here keeps the error next to the form instead of in a
    // toast after the round trip.
    validate_config(&config, config.postgres.data_directory.as_deref())
        .map_err(|error| error.to_string())?;
    Ok(config)
}

// ---------------------------------------------------------------------------
// Backups: create, history, verify, restore-into-clone.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
pub(super) enum BackupConfirm {
    ProductionBackup { database: String },
    Restore { backup: String, target: String },
}

// ---------------------------------------------------------------------------
// Audit log.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Admin accounts: list, create, activate/deactivate, grant/revoke SuperAdmin.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
pub(super) enum AdminConfirm {
    Deactivate { user: core::AdminUser },
    RevokeSuper { user: core::AdminUser },
    GrantSuper { user: core::AdminUser },
}

// ---------------------------------------------------------------------------
// Governance pages: members, project roles, app accounts, live sessions and
// the signed-in manager's own account. These screens read and write the
// WMS APPLICATION store through AdminDb's workspace methods; the manager
// admin accounts above them are a different world (admin_user, never mixed).
// ---------------------------------------------------------------------------

/// How many permission keys the catalogue offers — the denominator the roles
/// screen counts against. A const, not a method call in markup, so the number
/// is visible to anyone reading the dialog hint.
pub(super) const ALL_KEYS_LEN: usize = ALL_KEYS.len();

// ---------------------------------------------------------------------------
// Permission catalogue labels — ported from
// src/WMS.Admin/Security/ProjectPermGroups.cs so both panels speak the same
// words. The KEY is what code reads (English); the LABEL is what an operator
// reads (Vietnamese). An unknown key falls back to itself rather than lying.
// ---------------------------------------------------------------------------

pub(super) fn permission_label(key: &str) -> &str {
    match key {
        "project.view" => "Xem thông tin dự án",
        "project.edit" => "Sửa cấu hình dự án (tên, tiền mã, bộ cột…)",
        "drawing.view" => "Xem bản vẽ",
        "drawing.edit" => "Thêm / sửa / xoá bản vẽ",
        "material.view" => "Xem vật tư (mẻ thép)",
        "material.edit" => "Thêm / sửa / xoá vật tư",
        "weldmap.view" => "Xem weld map & lô nhập",
        "weldmap.edit" => "Sửa dữ liệu weld map",
        "weldmap.import" => "Nhập workbook weld map",
        "production.view" => "Xem pipeline sản xuất & xuất báo cáo",
        "production.edit" => "Ghi kết quả bước (Cutting → … → NDT)",
        "quality.view" => "Xem kết quả chất lượng",
        "quality.edit" => "Ghi kết quả NDE",
        "quality.approve" => "Phê duyệt chất lượng",
        "wps.view" => "Xem WPS",
        "wps.edit" => "Thêm / sửa WPS",
        "people.view" => "Xem người & chứng chỉ",
        "people.edit" => "Sửa người & chứng chỉ",
        "task.view" => "Xem công việc",
        "task.edit" => "Giao / cập nhật công việc",
        "export.run" => "Xuất báo cáo / sổ hàn",
        _ => key,
    }
}

/// Display groups mirror the .NET panel's ordering; ALL_KEYS is already laid
/// out so each prefix appears once, contiguously, in the same order.
pub(super) fn permission_group(key: &str) -> &'static str {
    match group_of(key) {
        "project" => "Dự án",
        "drawing" => "Bản vẽ",
        "material" => "Vật tư",
        "weldmap" => "Weld map",
        "production" => "Sản xuất (pipeline mối hàn)",
        "quality" => "Chất lượng (NDE)",
        "wps" => "WPS",
        "people" => "Nhân sự",
        "task" => "Công việc",
        "export" => "Xuất file",
        _ => "Khác",
    }
}

pub(super) fn perm_groups() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut groups: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
    for key in ALL_KEYS {
        match groups
            .iter_mut()
            .find(|(name, _)| *name == permission_group(key))
        {
            Some((_, keys)) => keys.push(key),
            None => groups.push((permission_group(key), vec![key])),
        }
    }
    groups
}

/// The checkbox line for one key. Reserved keys keep their catalogue slot for
/// migration continuity, but the label must not promise a fence the server
/// does not enforce — so it says "planned, no endpoint yet".
pub(super) fn permission_checkbox_label(key: &str) -> String {
    if is_reserved(key) {
        format!("{} — dự kiến, chưa có endpoint", permission_label(key))
    } else {
        permission_label(key).to_string()
    }
}

// ---------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------

/// The remove confirmation payload. Captured at button-press time so the
/// dialog names the exact person and project — and so the project id travels
/// with the confirm, because a Membership row does not carry its project.
#[derive(Clone, PartialEq)]
pub(super) struct MemberRemove {
    pub(super) user_id: i64,
    pub(super) username: String,
    pub(super) project_id: i64,
    pub(super) project_code: String,
}

// ---------------------------------------------------------------------------
// Roles
// ---------------------------------------------------------------------------

/// One dialog's worth of role editing. `id` None means create; `is_system`
/// rides along so the dialog can say why delete is unavailable for seed roles.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RoleDraft {
    pub(super) id: Option<i64>,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) is_active: bool,
    pub(super) is_system: bool,
    pub(super) keys: BTreeSet<String>,
}

/// The delete confirmation payload.
#[derive(Clone, PartialEq)]
pub(super) struct RoleConfirm {
    pub(super) id: i64,
    pub(super) name: String,
}

// ---------------------------------------------------------------------------
// App accounts (app_user) — the application's own sign-in accounts. A
// DIFFERENT store from the manager admins above: creating one here never
// grants manager access, and deactivating one never touches this window.
// ---------------------------------------------------------------------------

/// What the edit dialog's Save became a confirm for: deactivating an account
/// or demoting an Admin both bite immediately, so the dialog names the bite.
#[derive(Clone, PartialEq)]
pub(super) struct UserEditConfirm {
    pub(super) id: i64,
    pub(super) username: String,
    pub(super) display_name: String,
    pub(super) role: AppRole,
    pub(super) is_active: bool,
    pub(super) deactivate: bool,
    pub(super) demote: bool,
}

/// The reset-password confirm payload. The password is typed once and carried
/// only through these two fields; the dialog's input clears the moment the
/// first submit runs, so no secret lingers behind the confirmation.
#[derive(Clone, PartialEq)]
pub(super) struct UserResetConfirm {
    pub(super) id: i64,
    pub(super) username: String,
    pub(super) password: String,
}

// ---------------------------------------------------------------------------
// Live application sessions
// ---------------------------------------------------------------------------

/// The revoke confirmation payload. Only id and words — the token behind a
/// session is never held anywhere in this window, let alone shown.
#[derive(Clone, PartialEq)]
pub(super) struct SessionRevoke {
    pub(super) id: i64,
    pub(super) username: String,
    pub(super) device: String,
}

// ---------------------------------------------------------------------------
// My account — the signed-in manager's own session. No manager permission is
// required: a valid session is enough, exactly like the backend rule.
// ---------------------------------------------------------------------------

pub(super) fn panel_permission_group(key: &str) -> &'static str {
    match key.split('.').next().unwrap_or_default() {
        "dashboard" => "Tổng quan",
        "servers" => "Máy chủ",
        "members" | "roles" | "users" | "admins" | "sessions" => "Quản trị",
        "audit" => "Nhật ký",
        "backup" => "Sao lưu",
        "settings" => "Cấu hình",
        _ => "Khác",
    }
}

pub(super) fn panel_perm_groups() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut groups: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
    for key in access::ALL_PERMISSIONS.iter() {
        let group = panel_permission_group(key);
        if let Some(entry) = groups.iter_mut().find(|entry| entry.0 == group) {
            entry.1.push(key);
        } else {
            groups.push((group, vec![key]));
        }
    }
    groups
}

pub(super) fn panel_permission_label(key: &str) -> &'static str {
    match key {
        "servers.view" => "Xem máy chủ",
        "servers.control" => "Điều khiển máy chủ",
        "admins.manage" => "Quản lý tài khoản quản trị",
        "roles.manage" => "Quản lý vai trò dự án",
        "members.manage" => "Quản lý thành viên dự án",
        "users.manage" => "Quản lý tài khoản app (operator)",
        "settings.view" => "Xem cấu hình",
        "settings.update" => "Sửa cấu hình",
        "backup.manage" => "Sao lưu và khôi phục",
        "audit.view" => "Xem nhật ký",
        "dashboard.view" => "Xem bảng điều khiển",
        "sessions.view" => "Xem phiên đăng nhập",
        _ => "Quyền không xác định",
    }
}
