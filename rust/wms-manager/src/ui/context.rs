use std::collections::BTreeSet;

use dioxus::prelude::*;
use wms_core::manager::access;
use wms_core::manager::config::ManagerConfig;
use wms_core::security::AppRole;

use super::navigation::Route;
use super::pages::{
    AccountsPage, AdminsPage, AuditPage, BackupsPage, DashboardPage, MembersPage, MyAccountPage,
    RolesPage, SessionsPage, SettingsPage,
};
use crate::core::{self, AdminRoleRecord};
use crate::platform::MachineHealth;
use crate::service::ManagerService;

// ---------------------------------------------------------------------------
// The app.
// ---------------------------------------------------------------------------

/// The callbacks the route pages need. Grouping them here keeps App's render
/// tree free of forty closure parameters and gives the page renderer one
/// explicit, typed context.
#[derive(Clone, Copy)]
pub(super) struct PageActions {
    pub(super) on_refresh: EventHandler<()>,
    pub(super) on_start: EventHandler<()>,
    pub(super) on_stop: EventHandler<()>,
    pub(super) on_restart: EventHandler<()>,
    pub(super) on_pg_start: EventHandler<()>,
    pub(super) on_pg_stop: EventHandler<()>,
    pub(super) on_save_config: EventHandler<ManagerConfig>,
    pub(super) on_create_backup: EventHandler<(String, bool)>,
    pub(super) on_restore_clone: EventHandler<(String, String)>,
    pub(super) on_verify_backup: EventHandler<String>,
    pub(super) on_reload_backups: EventHandler<()>,
    pub(super) on_reload_audit: EventHandler<()>,
    pub(super) on_search_audit: EventHandler<(String, u32)>,
    pub(super) on_reload_ws_audit: EventHandler<()>,
    pub(super) on_search_ws: EventHandler<(String, String)>,
    pub(super) on_reload_admins: EventHandler<()>,
    pub(super) on_create_admin: EventHandler<(String, String, String, bool)>,
    pub(super) on_set_admin_active: EventHandler<(i64, String, bool, bool)>,
    pub(super) on_set_admin_super: EventHandler<(i64, String, bool, bool)>,
    pub(super) on_edit_admin_display: EventHandler<(i64, String, bool, bool)>,
    pub(super) on_reset_admin_password: EventHandler<(i64, String)>,
    pub(super) on_unlock_admin: EventHandler<i64>,
    pub(super) on_open_grants: EventHandler<i64>,
    pub(super) on_save_grants: EventHandler<(i64, Vec<i64>, Vec<String>)>,
    pub(super) on_close_grants: EventHandler<()>,
    pub(super) on_select_member_project: EventHandler<i64>,
    pub(super) on_select_user_projects: EventHandler<i64>,
    pub(super) on_assign_member: EventHandler<(i64, i64, i64)>,
    pub(super) on_remove_member: EventHandler<(i64, i64)>,
    pub(super) on_reload_members: EventHandler<()>,
    pub(super) on_reload_roles: EventHandler<()>,
    pub(super) on_create_role: EventHandler<(String, String, Vec<String>)>,
    pub(super) on_update_role: EventHandler<(i64, String, String, bool, Vec<String>)>,
    pub(super) on_delete_role: EventHandler<i64>,
    pub(super) on_reload_sessions: EventHandler<()>,
    pub(super) on_revoke_app_session: EventHandler<(i64, String)>,
    pub(super) on_clear_session_filter: EventHandler<()>,
    pub(super) on_reload_users: EventHandler<()>,
    pub(super) on_create_app_user: EventHandler<(String, String, AppRole, String)>,
    pub(super) on_update_app_user: EventHandler<(i64, String, AppRole, bool)>,
    pub(super) on_reset_app_user_password: EventHandler<(i64, String, String)>,
    pub(super) on_unlock_app_user: EventHandler<i64>,
    pub(super) on_revoke_app_user_sessions: EventHandler<(i64, String)>,
    pub(super) on_view_user_sessions: EventHandler<(i64, String)>,
    pub(super) on_change_own_password: EventHandler<(String, String)>,
}

/// One render of the signed-in manager: the route plus the data and callbacks
/// that page needs. Built once per render, passed to route_pages.
pub(super) struct PageContext {
    pub(super) route: Route,
    pub(super) manager: ManagerService,
    pub(super) granted: BTreeSet<String>,
    pub(super) status: Option<core::StatusOutput>,
    pub(super) health: Option<(bool, Option<u128>)>,
    pub(super) machine: Option<MachineHealth>,
    pub(super) stats: Option<core::DashboardStats>,
    pub(super) busy: Option<&'static str>,
    pub(super) backups: Vec<core::BackupRecord>,
    pub(super) backups_loaded: bool,
    pub(super) audit_entries: Vec<core::AuditEntry>,
    pub(super) audit_page: Option<core::AdminAuditPage>,
    pub(super) audit_loaded: bool,
    pub(super) ws_audit: Option<core::WorkspaceAuditPage>,
    pub(super) ws_audit_loaded: bool,
    pub(super) admins: Vec<core::AdminUser>,
    pub(super) admins_loaded: bool,
    pub(super) admin_roles: Vec<AdminRoleRecord>,
    pub(super) grants_editor: Option<(i64, Vec<i64>, Vec<String>)>,
    pub(super) projects: Vec<core::ProjectLite>,
    pub(super) projects_loaded: bool,
    pub(super) members: Vec<core::Membership>,
    pub(super) member_user_projects: Vec<core::UserProject>,
    pub(super) member_user_projects_loaded: bool,
    pub(super) pick_users: Vec<core::AppUserLite>,
    pub(super) pick_roles: Vec<core::AppRoleLite>,
    pub(super) member_project: Option<i64>,
    pub(super) members_loaded: bool,
    pub(super) pickers_loaded: bool,
    pub(super) roles: Vec<core::AppRoleRecord>,
    pub(super) roles_loaded: bool,
    pub(super) sessions: Vec<core::OperatorSession>,
    pub(super) session_user_filter: Option<(i64, String)>,
    pub(super) sessions_loaded: bool,
    pub(super) users: Vec<core::AppUser>,
    pub(super) users_loaded: bool,
    pub(super) my_admin: Option<core::AdminUser>,
    pub(super) actions: PageActions,
}

/// Render the signed-in page from one explicit context. The shell keeps the
/// navigation/toasts/confirmation; this function owns only the route body.
pub(super) fn route_pages(ctx: &PageContext) -> Element {
    let route = ctx.route;
    let manager = &ctx.manager;
    let granted = &ctx.granted;
    let status = ctx.status.clone();
    let health = ctx.health;
    let machine = ctx.machine.clone();
    let stats = ctx.stats.clone();
    let busy = ctx.busy;
    let backups = ctx.backups.clone();
    let backups_loaded = ctx.backups_loaded;
    let audit_entries = ctx.audit_entries.clone();
    let audit_page = ctx.audit_page.clone();
    let audit_loaded = ctx.audit_loaded;
    let ws_audit = ctx.ws_audit.clone();
    let ws_audit_loaded = ctx.ws_audit_loaded;
    let admins = ctx.admins.clone();
    let admins_loaded = ctx.admins_loaded;
    let admin_roles = ctx.admin_roles.clone();
    let grants_editor = ctx.grants_editor.clone();
    let projects = ctx.projects.clone();
    let projects_loaded = ctx.projects_loaded;
    let members = ctx.members.clone();
    let member_user_projects = ctx.member_user_projects.clone();
    let member_user_projects_loaded = ctx.member_user_projects_loaded;
    let pick_users = ctx.pick_users.clone();
    let pick_roles = ctx.pick_roles.clone();
    let member_project = ctx.member_project;
    let members_loaded = ctx.members_loaded;
    let pickers_loaded = ctx.pickers_loaded;
    let roles = ctx.roles.clone();
    let roles_loaded = ctx.roles_loaded;
    let sessions = ctx.sessions.clone();
    let session_user_filter = ctx.session_user_filter.clone();
    let sessions_loaded = ctx.sessions_loaded;
    let users = ctx.users.clone();
    let users_loaded = ctx.users_loaded;
    let my_admin = ctx.my_admin.clone();
    let PageActions {
        on_refresh,
        on_start,
        on_stop,
        on_restart,
        on_pg_start,
        on_pg_stop,
        on_save_config,
        on_create_backup,
        on_restore_clone,
        on_verify_backup,
        on_reload_backups,
        on_reload_audit,
        on_search_audit,
        on_reload_ws_audit,
        on_search_ws,
        on_reload_admins,
        on_create_admin,
        on_set_admin_active,
        on_set_admin_super,
        on_edit_admin_display,
        on_reset_admin_password,
        on_unlock_admin,
        on_open_grants,
        on_save_grants,
        on_close_grants,
        on_select_member_project,
        on_select_user_projects,
        on_assign_member,
        on_remove_member,
        on_reload_members,
        on_reload_roles,
        on_create_role,
        on_update_role,
        on_delete_role,
        on_reload_sessions,
        on_revoke_app_session,
        on_clear_session_filter,
        on_reload_users,
        on_create_app_user,
        on_update_app_user,
        on_reset_app_user_password,
        on_unlock_app_user,
        on_revoke_app_user_sessions,
        on_view_user_sessions,
        on_change_own_password,
    } = ctx.actions;
    match route {
        Route::Dashboard => rsx! {
            DashboardPage {
                status,
                config: manager.config().clone(),
                health,
                machine,
                stats,
                can_view: granted.contains(access::DASHBOARD_VIEW),
                can_control: granted.contains(access::SERVERS_CONTROL),
                busy,
                on_refresh,
                on_start,
                on_stop,
                on_restart,
                on_pg_start,
                on_pg_stop,
            }
        },
        Route::Settings => rsx! {
            SettingsPage {
                config: manager.config().clone(),
                can_update: granted.contains(access::SETTINGS_UPDATE),
                busy,
                on_save: on_save_config,
            }
        },
        Route::Backups => rsx! {
            BackupsPage {
                config: manager.config().clone(),
                history: backups,
                loaded: backups_loaded,
                can_manage: granted.contains(access::BACKUP_MANAGE),
                busy,
                on_create: on_create_backup,
                on_restore: on_restore_clone,
                on_verify: on_verify_backup,
                on_reload: on_reload_backups,
            }
        },
        Route::Audit => rsx! {
            AuditPage {
                entries: audit_entries,
                audit_page,
                loaded: audit_loaded,
                on_search_audit,
                can_view: granted.contains(access::AUDIT_VIEW),
                on_reload: on_reload_audit,
                ws_page: ws_audit,
                ws_loaded: ws_audit_loaded,
                on_reload_ws: on_reload_ws_audit,
                on_search_ws,
            }
        },
        Route::Admins => rsx! {
            AdminsPage {
                admins,
                loaded: admins_loaded,
                can_manage: granted.contains(access::ADMINS_MANAGE),
                self_user_id: manager.session().user_id,
                busy,
                on_reload: on_reload_admins,
                on_create: on_create_admin,
                on_set_active: on_set_admin_active,
                on_set_super: on_set_admin_super,
                on_edit_display: on_edit_admin_display,
                on_reset_password: on_reset_admin_password,
                on_unlock: on_unlock_admin,
                roles: admin_roles,
                grants_editor,
                on_open_grants,
                on_save_grants,
                on_close_grants,
            }
        },
        Route::Members => rsx! {
            MembersPage {
                can_manage: granted.contains(access::MEMBERS_MANAGE),
                projects,
                members,
                user_projects: member_user_projects,
                user_projects_loaded: member_user_projects_loaded,
                pick_users,
                pick_roles,
                selected: member_project,
                loaded: projects_loaded,
                members_loaded,
                pickers_loaded,
                busy,
                on_select: on_select_member_project,
                on_select_user: on_select_user_projects,
                on_assign: on_assign_member,
                on_remove: on_remove_member,
                on_reload: on_reload_members,
            }
        },
        Route::Roles => rsx! {
            RolesPage {
                can_manage: granted.contains(access::ROLES_MANAGE),
                roles,
                loaded: roles_loaded,
                busy,
                on_reload: on_reload_roles,
                on_create: on_create_role,
                on_update: on_update_role,
                on_delete: on_delete_role,
            }
        },
        Route::Sessions => rsx! {
            SessionsPage {
                has_sessions_view: granted.contains(access::SESSIONS_VIEW),
                has_users_manage: granted.contains(access::USERS_MANAGE),
                sessions,
                filter_name: session_user_filter.map(|(_, name)| name),
                loaded: sessions_loaded,
                busy,
                on_reload: on_reload_sessions,
                on_revoke: on_revoke_app_session,
                on_clear_filter: on_clear_session_filter,
            }
        },
        Route::Accounts => rsx! {
            AccountsPage {
                can_manage: granted.contains(access::USERS_MANAGE),
                users,
                loaded: users_loaded,
                busy,
                on_reload: on_reload_users,
                on_create: on_create_app_user,
                on_update: on_update_app_user,
                on_reset_password: on_reset_app_user_password,
                on_unlock: on_unlock_app_user,
                on_revoke_all: on_revoke_app_user_sessions,
                on_view_sessions: on_view_user_sessions,
            }
        },
        Route::MyAccount => rsx! {
            MyAccountPage {
                username: manager.session().username.clone(),
                role_label: if manager.session().is_superadmin {
                    "SuperAdmin".to_string()
                } else {
                    "Admin".to_string()
                },
                expires_at: manager.session().expires_at,
                display_name: my_admin.as_ref().map(|user| user.display_name.clone()),
                last_login: my_admin.as_ref().and_then(|user| user.last_login_at),
                perms: granted.clone(),
                busy,
                on_change_password: on_change_own_password,
            }
        },
    }
}
