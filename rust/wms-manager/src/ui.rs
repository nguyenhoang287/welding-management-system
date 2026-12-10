//! WMS Server Manager — the native Dioxus UI.
//!
//! House rules that shape this module:
//!
//! 1. **Every blocking call hops to the blocking pool.** `AdminDb` IO, process
//!    control and pg_dump/pg_restore run inside `tokio::task::spawn_blocking`.
//! 2. **The UI owns no business rule.** `ManagerService`/`AdminDb` decide
//!    operations and `wms_core::manager::access` decides permissions.
//! 3. **Destructive actions confirm in two steps** via `ConfirmDialog`.
//! 4. **Everything visual comes from `wms_ui`**.

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::Utc;
use dioxus::prelude::*;
use wms_core::manager::access;
use wms_core::manager::config::{ManagerConfig, describe_extra_args};
use wms_core::security::AppRole;
use wms_core::security::project_permissions::{ALL_KEYS, is_known};
use wms_ui::{
    Card, Cell, Checkbox, ConfirmDialog, Dialog, EmptyState, Field, Forbidden, MeterBar, PageHead,
    PillTone, Row, ServerBanner, Skeleton, Spinner, StatCard, Table, TextInput, TrendChart,
    all_css,
};

mod actions;
mod bridge;
mod context;
mod navigation;
mod pages;
mod refresh;
mod shell;
mod state;
mod support;

// Re-export helpers and types for `src/ui/pages/*.rs` (`use super::super::*;`).
use bridge::{block_perms, fmt_bytes, fmt_unix, fmt_utc};
use context::PageContext;
use navigation::{Route, ShellView, status_banner};
use shell::{AppViewContext, app_view};
use state::UiState;
use support::{
    ALL_KEYS_LEN, AdminConfirm, BackupConfirm, MemberRemove, RoleConfirm, RoleDraft, SessionRevoke,
    SettingsDraft, SettingsInput, UserEditConfirm, UserResetConfirm, build_config, edit_draft,
    panel_perm_groups, panel_permission_label, perm_groups, permission_checkbox_label,
};

use crate::core::{self, AdminRoleRecord};
use crate::platform::MachineHealth;

/// How many audit rows the log page asks for.
const AUDIT_LIMIT: u32 = 100;

/// How long a toast lives before it dismisses itself.
const TOAST_LIFETIME: Duration = Duration::from_secs(8);

#[component]
pub fn App() -> Element {
    let mut state = UiState::init();
    let css = use_hook(all_css);

    // Refresh server status every 15s while signed in so changes made elsewhere
    // appear without manual reloads.
    use_future(move || async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if state.service.read().is_some() {
                state.refresh_now();
            }
        }
    });

    // Re-read the active permission catalogue on route transitions so grants
    // changed in another window never leave stale nav controls.
    use_effect(move || {
        let _ = (state.route)();
        let Some(manager) = state.service.read().clone() else {
            return;
        };
        spawn(async move {
            if let Ok(set) = block_perms(manager).await {
                state.perms.set(set);
            }
        });
    });

    // First paint: try the remembered session once, then probe admin count.
    let mut restore_attempted = use_signal(|| false);
    use_effect(move || {
        if restore_attempted.replace(true) {
            return;
        }
        state.restore_initial_session();
    });

    // Entering a page loads its data once; sign-out clears loaded flags.
    use_effect(move || {
        if state.service.read().is_none() {
            return;
        }
        match (state.route)() {
            Route::Audit => {
                if !(state.audit_loaded)() {
                    state.load_audit_now();
                }
                if state.perms.read().contains(access::AUDIT_VIEW) && !(state.ws_audit_loaded)() {
                    state.load_ws_audit_now();
                }
            }
            Route::Admins if !(state.admins_loaded)() => state.load_admins_now(),
            Route::Backups if !(state.backups_loaded)() => state.load_backups_now(),
            Route::Dashboard if (state.status)().is_none() => state.refresh_now(),
            Route::Members => {
                let can_manage = state.perms.read().contains(access::MEMBERS_MANAGE);
                if can_manage && !(state.projects_loaded)() {
                    state.load_projects_now();
                }
                if can_manage && !(state.pickers_loaded)() {
                    state.load_pickers_now();
                }
                if can_manage
                    && let Some(project_id) = (state.member_project)()
                    && !(state.members_loaded)()
                {
                    state.load_members_now(project_id);
                }
            }
            Route::Roles
                if state.perms.read().contains(access::ROLES_MANAGE) && !(state.roles_loaded)() =>
            {
                state.load_roles_now();
            }
            Route::Accounts
                if state.perms.read().contains(access::USERS_MANAGE) && !(state.users_loaded)() =>
            {
                state.load_users_now();
            }
            Route::Sessions
                if state.perms.read().contains(access::USERS_MANAGE)
                    && !(state.sessions_loaded)() =>
            {
                state.load_sessions_now();
            }
            _ => {}
        }
    });

    let shell_view = state.service.read().clone().map(|manager| ShellView {
        granted: state.perms.read().clone(),
        banner: match (state.status)() {
            Some(ref value) if state.perms.read().contains(access::SERVERS_VIEW) => {
                status_banner(value, manager.config(), (state.health)(), state.route)
            }
            _ => None,
        },
        manager,
    });

    let page_context = shell_view.as_ref().map(|view| PageContext {
        route: (state.route)(),
        manager: view.manager.clone(),
        granted: view.granted.clone(),
        status: (state.status)(),
        health: (state.health)(),
        machine: state.machine.read().clone(),
        stats: state.stats.read().clone(),
        busy: (state.busy)(),
        backups: (state.backups)(),
        backups_loaded: (state.backups_loaded)(),
        audit_entries: (state.audit_entries)(),
        audit_page: (state.audit_page)(),
        audit_loaded: (state.audit_loaded)(),
        ws_audit: (state.ws_audit)(),
        ws_audit_loaded: (state.ws_audit_loaded)(),
        admins: (state.admins)(),
        admins_loaded: (state.admins_loaded)(),
        admin_roles: (state.admin_roles)(),
        grants_editor: (state.grants_editor)(),
        projects: (state.projects)(),
        projects_loaded: (state.projects_loaded)(),
        members: (state.members)(),
        member_user_projects: (state.member_user_projects)(),
        member_user_projects_loaded: (state.member_user_projects_loaded)(),
        pick_users: (state.pick_users)(),
        pick_roles: (state.pick_roles)(),
        member_project: (state.member_project)(),
        members_loaded: (state.members_loaded)(),
        pickers_loaded: (state.pickers_loaded)(),
        roles: (state.roles)(),
        roles_loaded: (state.roles_loaded)(),
        sessions: (state.sessions)(),
        session_user_filter: (state.session_user_filter)(),
        sessions_loaded: (state.sessions_loaded)(),
        users: (state.users)(),
        users_loaded: (state.users_loaded)(),
        my_admin: (state.my_admin)(),
        actions: state.build_page_actions(),
    });

    let app_view_context = AppViewContext {
        css: &css,
        shell_view,
        page_context,
        toasts: state.toasts,
        route: state.route,
        confirm: state.confirm,
        busy: (state.busy)(),
        on_sign_out: EventHandler::new(move |_| state.sign_out()),
        on_stop_confirmed: EventHandler::new(move |_| state.on_stop_confirmed()),
        on_restart_confirmed: EventHandler::new(move |_| state.on_restart_confirmed()),
        db_path: state.db_path,
        admin_count: (state.admin_count)(),
        probing: (state.probing)(),
        signing_in: (state.signing_in)(),
        setting_up: (state.setting_up)(),
        username: state.username,
        password: state.password,
        remember: state.remember,
        auth_error: (state.auth_error)(),
        auth_notice: (state.auth_notice)(),
        restoring: (state.restoring)(),
        setup_name: state.setup_name,
        setup_display: state.setup_display,
        setup_password: state.setup_password,
        context_path: (state.context_path)(),
        on_probe: EventHandler::new(move |_| state.probe_now((state.injected_db)())),
        on_login: EventHandler::new(move |_| state.on_login()),
        on_setup: EventHandler::new(move |_| state.on_setup()),
    };
    app_view(app_view_context)
}
