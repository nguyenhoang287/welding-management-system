use std::collections::BTreeSet;
use std::path::PathBuf;

use dioxus::prelude::*;
use wms_ui::ToastItem;

use super::TOAST_LIFETIME;
use super::bridge::{
    Work, WorkOutcome, authenticate_with, block_health, block_perms, block_status,
    context_data_dir, count_admins, next_toast_id, open_db, resume_with,
};
use super::navigation::{AppConfirm, Route};
use crate::core::{self, AdminDb, AdminRoleRecord, SignInRequest};
use crate::platform::MachineHealth;
use crate::service::ManagerService;

/// All reactive signals owned by the top-level manager window.
///
/// Every field is a Dioxus `Signal` (which is `Copy`), so `UiState` itself is
/// `Copy` and can be captured directly by async tasks and event handlers
/// without cloning or keeping 1,500 lines of closures inside `App()`.
pub(super) type GrantsEditorState = (i64, Vec<i64>, Vec<String>);

#[derive(Clone, Copy)]
pub(super) struct UiState {
    pub(super) injected_db: Signal<Option<AdminDb>>,
    pub(super) context_path: Signal<Option<PathBuf>>,
    pub(super) session_key: Signal<Option<String>>,

    pub(super) service: Signal<Option<ManagerService>>,
    pub(super) perms: Signal<BTreeSet<String>>,
    pub(super) admin_count: Signal<Option<i64>>,
    pub(super) route: Signal<Route>,
    pub(super) toasts: Signal<Vec<ToastItem>>,
    pub(super) busy: Signal<Option<&'static str>>,

    pub(super) db_path: Signal<PathBuf>,

    pub(super) username: Signal<String>,
    pub(super) password: Signal<String>,
    pub(super) remember: Signal<bool>,
    pub(super) auth_error: Signal<Option<String>>,
    pub(super) auth_notice: Signal<Option<String>>,
    pub(super) restoring: Signal<bool>,
    pub(super) signing_in: Signal<bool>,
    pub(super) setting_up: Signal<bool>,
    pub(super) probing: Signal<bool>,
    pub(super) setup_name: Signal<String>,
    pub(super) setup_display: Signal<String>,
    pub(super) setup_password: Signal<String>,

    pub(super) status: Signal<Option<core::StatusOutput>>,
    pub(super) health: Signal<Option<(bool, Option<u128>)>>,
    pub(super) machine: Signal<Option<MachineHealth>>,
    pub(super) stats: Signal<Option<core::DashboardStats>>,
    pub(super) audit_entries: Signal<Vec<core::AuditEntry>>,
    pub(super) audit_loaded: Signal<bool>,
    pub(super) audit_query: Signal<String>,
    pub(super) audit_page_no: Signal<u32>,
    pub(super) audit_page: Signal<Option<core::AdminAuditPage>>,
    pub(super) admins: Signal<Vec<core::AdminUser>>,
    pub(super) my_admin: Signal<Option<core::AdminUser>>,
    pub(super) admins_loaded: Signal<bool>,
    pub(super) admin_roles: Signal<Vec<AdminRoleRecord>>,
    pub(super) grants_editor: Signal<Option<GrantsEditorState>>,
    pub(super) backups: Signal<Vec<core::BackupRecord>>,
    pub(super) backups_loaded: Signal<bool>,
    pub(super) confirm: Signal<Option<AppConfirm>>,

    pub(super) projects: Signal<Vec<core::ProjectLite>>,
    pub(super) projects_loaded: Signal<bool>,
    pub(super) member_project: Signal<Option<i64>>,
    pub(super) members: Signal<Vec<core::Membership>>,
    pub(super) member_user_projects: Signal<Vec<core::UserProject>>,
    pub(super) member_user_projects_loaded: Signal<bool>,
    pub(super) members_loaded: Signal<bool>,
    pub(super) pick_users: Signal<Vec<core::AppUserLite>>,
    pub(super) pick_roles: Signal<Vec<core::AppRoleLite>>,
    pub(super) pickers_loaded: Signal<bool>,
    pub(super) roles: Signal<Vec<core::AppRoleRecord>>,
    pub(super) roles_loaded: Signal<bool>,
    pub(super) users: Signal<Vec<core::AppUser>>,
    pub(super) users_loaded: Signal<bool>,
    pub(super) session_user_filter: Signal<Option<(i64, String)>>,
    pub(super) sessions: Signal<Vec<core::OperatorSession>>,
    pub(super) sessions_loaded: Signal<bool>,
    pub(super) ws_audit: Signal<Option<core::WorkspaceAuditPage>>,
    pub(super) ws_entity: Signal<String>,
    pub(super) ws_query: Signal<String>,
    pub(super) ws_audit_loaded: Signal<bool>,
}

impl UiState {
    pub(super) fn init() -> Self {
        // Context is read once at the component's top level. Putting the
        // context hook inside use_signal's initializer nests one hook borrow
        // inside another and panics before the first paint.
        let injected_db = try_use_context::<AdminDb>();
        let context_path = try_use_context::<PathBuf>();
        let session_key = try_use_context::<String>();
        let injected_db = use_signal(|| injected_db.clone());
        let context_path = use_signal(|| context_path.clone());
        let session_key = use_signal(|| session_key.clone());

        Self {
            injected_db,
            context_path,
            session_key,
            service: use_signal(|| None::<ManagerService>),
            perms: use_signal(BTreeSet::<String>::new),
            admin_count: use_signal(|| None::<i64>),
            route: use_signal(|| Route::Dashboard),
            toasts: use_signal(Vec::<ToastItem>::new),
            busy: use_signal(|| None::<&'static str>),
            db_path: use_signal(|| context_data_dir(context_path().as_deref())),
            username: use_signal(String::new),
            password: use_signal(String::new),
            remember: use_signal(|| true),
            auth_error: use_signal(|| None::<String>),
            auth_notice: use_signal(|| None::<String>),
            restoring: use_signal(|| false),
            signing_in: use_signal(|| false),
            setting_up: use_signal(|| false),
            probing: use_signal(|| false),
            setup_name: use_signal(String::new),
            setup_display: use_signal(|| "Administrator".to_string()),
            setup_password: use_signal(String::new),
            status: use_signal(|| None::<core::StatusOutput>),
            health: use_signal(|| None::<(bool, Option<u128>)>),
            machine: use_signal(|| None::<MachineHealth>),
            stats: use_signal(|| None::<core::DashboardStats>),
            audit_entries: use_signal(Vec::<core::AuditEntry>::new),
            audit_loaded: use_signal(|| false),
            audit_query: use_signal(String::new),
            audit_page_no: use_signal(|| 1u32),
            audit_page: use_signal(|| None::<core::AdminAuditPage>),
            admins: use_signal(Vec::<core::AdminUser>::new),
            my_admin: use_signal(|| None::<core::AdminUser>),
            admins_loaded: use_signal(|| false),
            admin_roles: use_signal(Vec::<AdminRoleRecord>::new),
            grants_editor: use_signal(|| None::<(i64, Vec<i64>, Vec<String>)>),
            backups: use_signal(Vec::<core::BackupRecord>::new),
            backups_loaded: use_signal(|| false),
            confirm: use_signal(|| None::<AppConfirm>),
            projects: use_signal(Vec::<core::ProjectLite>::new),
            projects_loaded: use_signal(|| false),
            member_project: use_signal(|| None::<i64>),
            members: use_signal(Vec::<core::Membership>::new),
            member_user_projects: use_signal(Vec::<core::UserProject>::new),
            member_user_projects_loaded: use_signal(|| false),
            members_loaded: use_signal(|| false),
            pick_users: use_signal(Vec::<core::AppUserLite>::new),
            pick_roles: use_signal(Vec::<core::AppRoleLite>::new),
            pickers_loaded: use_signal(|| false),
            roles: use_signal(Vec::<core::AppRoleRecord>::new),
            roles_loaded: use_signal(|| false),
            users: use_signal(Vec::<core::AppUser>::new),
            users_loaded: use_signal(|| false),
            session_user_filter: use_signal(|| None::<(i64, String)>),
            sessions: use_signal(Vec::<core::OperatorSession>::new),
            sessions_loaded: use_signal(|| false),
            ws_audit: use_signal(|| None::<core::WorkspaceAuditPage>),
            ws_entity: use_signal(String::new),
            ws_query: use_signal(String::new),
            ws_audit_loaded: use_signal(|| false),
        }
    }

    pub(super) fn push_toast(mut self, message: String, is_error: bool) {
        let id = next_toast_id();
        self.toasts.write().push(ToastItem {
            id,
            message,
            is_error,
        });
        spawn(async move {
            tokio::time::sleep(TOAST_LIFETIME).await;
            self.toasts.write().retain(|toast| toast.id != id);
        });
    }

    pub(super) fn run(mut self, label: &'static str, work: Work) {
        if (self.busy)().is_some() {
            return;
        }
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        self.busy.set(Some(label));
        spawn(async move {
            let mut current = None;
            let outcome = match tokio::task::spawn_blocking(move || work(manager)).await {
                Ok((manager, outcome)) => {
                    // Commit the possibly-mutated service back into the signal
                    // (save_config changes the internal configuration copy).
                    self.service.set(Some(manager.clone()));
                    current = Some(manager);
                    outcome
                }
                Err(join) => WorkOutcome::error(format!("The {label} task failed: {join}")),
            };
            self.busy.set(None);
            self.push_toast(outcome.message, outcome.is_error);

            let follow_up = current.or_else(|| self.service.read().clone());
            if outcome.refresh_status
                && let Some(manager) = follow_up.clone()
            {
                match block_status(manager.clone()).await {
                    Ok(value) => self.status.set(Some(value)),
                    Err(message) => self.push_toast(message, true),
                }
                self.health
                    .set(Some(block_health(manager.config().clone()).await));
            }
            if outcome.reload_backups {
                self.load_backups_now();
            }
            if outcome.reload_admins {
                self.load_admins_now();
            }
            if outcome.reload_projects {
                self.load_projects_now();
            }
            if outcome.reload_members
                && let Some(project_id) = (self.member_project)()
            {
                self.load_members_now(project_id);
            }
            if outcome.reload_roles {
                self.load_roles_now();
            }
            if outcome.reload_users {
                self.load_users_now();
            }
            if outcome.reload_sessions {
                self.load_sessions_now();
            }
            if outcome.reload_ws_audit {
                if (self.route)() == Route::Audit {
                    self.load_ws_audit_now();
                } else {
                    self.ws_audit_loaded.set(false);
                }
            }
        });
    }

    pub(super) fn probe_now(mut self, injected: Option<AdminDb>) {
        let path = (self.db_path)();
        spawn(async move {
            self.probing.set(true);
            let result = count_admins(injected, path).await;
            self.probing.set(false);
            match result {
                Ok(count) => {
                    self.admin_count.set(Some(count));
                    self.auth_error.set(None);
                }
                Err(message) => self.auth_error.set(Some(message)),
            }
        });
    }

    pub(super) fn enter_shell(mut self, db: AdminDb, session: core::Session) {
        self.auth_notice.set(None);
        let data_dir = context_data_dir((self.context_path)().as_deref());
        let manager = match ManagerService::new(db, data_dir, session) {
            Ok(manager) => manager,
            Err(error) => {
                self.auth_error.set(Some(format!(
                    "Could not read the manager configuration: {error}"
                )));
                return;
            }
        };
        self.service.set(Some(manager.clone()));
        self.auth_error.set(None);
        self.route.set(Route::Dashboard);
        spawn(async move {
            match block_perms(manager).await {
                Ok(set) => self.perms.set(set),
                Err(message) => self.push_toast(message, true),
            }
        });
    }

    pub(super) fn on_login(mut self) {
        if (self.signing_in)() || (self.restoring)() {
            return;
        }
        self.auth_error.set(None);
        self.auth_notice.set(None);
        let request = SignInRequest {
            username: (self.username)().trim().to_string(),
            password: (self.password)(),
            remember: (self.remember)(),
        };
        if request.username.is_empty() || request.password.is_empty() {
            self.auth_error
                .set(Some("Enter a username and a password.".into()));
            return;
        }
        let injected = (self.injected_db)();
        let path = (self.db_path)();
        let key = (self.session_key)();
        let save_session = (self.remember)();
        self.signing_in.set(true);
        spawn(async move {
            let result = authenticate_with(injected, path.clone(), request).await;
            match result {
                Ok((db, authenticated)) => {
                    self.password.set(String::new());
                    let session = authenticated.session.clone();
                    let persistence = tokio::task::spawn_blocking(move || match key {
                        Some(key) if save_session => {
                            crate::remember_ui_session(&path, &authenticated, &key)
                        }
                        Some(key) => crate::forget_ui_session(&key),
                        None => Ok(()),
                    })
                    .await
                    .map_err(|join| format!("Session task failed: {join}"))
                    .and_then(|result| result.map_err(|error| error.to_string()));
                    if let Err(message) = persistence {
                        self.push_toast(format!("Session persistence failed: {message}"), true);
                    }
                    self.enter_shell(db, session);
                    self.push_toast("Signed in.".into(), false);
                }
                Err(message) => self.auth_error.set(Some(message)),
            }
            self.signing_in.set(false);
        });
    }

    pub(super) fn on_setup(mut self) {
        if (self.setting_up)() {
            return;
        }
        self.auth_error.set(None);
        self.auth_notice.set(None);
        let name = (self.setup_name)().trim().to_string();
        let display = if (self.setup_display)().trim().is_empty() {
            "Administrator".to_string()
        } else {
            (self.setup_display)().trim().to_string()
        };
        let pass = (self.setup_password)();
        if name.is_empty() || pass.chars().count() < 8 {
            self.auth_error.set(Some(
                "A username is required and the password needs at least 8 characters.".into(),
            ));
            return;
        }
        let injected = (self.injected_db)();
        let path = (self.db_path)();
        self.setting_up.set(true);
        spawn(async move {
            let result = async {
                let mut db = open_db(injected, path).await?;
                tokio::task::spawn_blocking(move || {
                    db.create_first_superadmin(&name, &pass, &display)
                        .map_err(|error| error.to_string())
                })
                .await
                .map_err(|join| format!("Setup task failed: {join}"))?
            }
            .await;
            match result {
                Ok(id) => {
                    self.setup_password.set(String::new());
                    self.auth_notice.set(Some(format!(
                        "SuperAdmin created (id {id}). Setup is now locked — sign in below."
                    )));
                    match count_admins((self.injected_db)(), (self.db_path)()).await {
                        Ok(count) => self.admin_count.set(Some(count)),
                        Err(message) => self.auth_error.set(Some(message)),
                    }
                }
                Err(message) => self.auth_error.set(Some(message)),
            }
            self.setting_up.set(false);
        });
    }

    pub(super) fn sign_out(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        let injected = (self.injected_db)();
        let key = (self.session_key)();
        spawn(async move {
            let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let db = injected.ok_or_else(|| "PostgreSQL store unavailable.".to_string())?;
                db.logout(manager.session())
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|join| format!("Sign-out task failed: {join}"))
            .and_then(|inner| inner);
            match result {
                Ok(()) => {
                    self.service.set(None);
                    self.perms.set(BTreeSet::new());
                    self.status.set(None);
                    self.health.set(None);
                    self.audit_entries.set(Vec::new());
                    self.audit_loaded.set(false);
                    self.admins.set(Vec::new());
                    self.admins_loaded.set(false);
                    self.backups.set(Vec::new());
                    self.backups_loaded.set(false);
                    self.projects.set(Vec::new());
                    self.projects_loaded.set(false);
                    self.member_project.set(None);
                    self.members.set(Vec::new());
                    self.members_loaded.set(false);
                    self.pick_users.set(Vec::new());
                    self.pick_roles.set(Vec::new());
                    self.pickers_loaded.set(false);
                    self.roles.set(Vec::new());
                    self.roles_loaded.set(false);
                    self.users.set(Vec::new());
                    self.users_loaded.set(false);
                    self.session_user_filter.set(None);
                    self.sessions.set(Vec::new());
                    self.sessions_loaded.set(false);
                    self.ws_audit.set(None);
                    self.ws_audit_loaded.set(false);
                    self.route.set(Route::Dashboard);
                    self.username.set(String::new());
                    self.password.set(String::new());
                    self.admin_count.set(None);
                    self.probe_now((self.injected_db)());
                    if let Some(key) = key {
                        let removal = tokio::task::spawn_blocking(move || {
                            crate::forget_ui_session(&key).map_err(|error| error.to_string())
                        })
                        .await
                        .map_err(|join| format!("Sign-out task failed: {join}"))
                        .and_then(|inner| inner);
                        if let Err(message) = removal {
                            self.push_toast(
                                format!(
                                    "Signed out, but the remembered token could not be removed: {message}"
                                ),
                                true,
                            );
                        }
                    }
                }
                Err(message) => self.push_toast(format!("Sign-out failed: {message}"), true),
            }
        });
    }

    pub(super) fn restore_initial_session(mut self) {
        let injected = (self.injected_db)();
        let path = (self.db_path)().clone();
        let key = (self.session_key)();
        spawn(async move {
            self.restoring.set(true);
            let result = match (key, injected.clone()) {
                (Some(key), Some(db)) => resume_with(Some(db), path.clone(), key).await,
                (_, None) => Err("This launcher did not provide an admin database.".into()),
                (None, Some(_)) => {
                    Err("This launcher did not provide a remembered-session store.".into())
                }
            };
            match result {
                Ok(authenticated) => {
                    if let Some(db) = injected {
                        self.enter_shell(db, authenticated.session);
                    }
                }
                Err(message) => {
                    let remembered = message == core::Error::CredentialNotFound.to_string();
                    self.probe_now(injected);
                    if !remembered {
                        self.auth_notice.set(Some(message));
                    }
                }
            }
            self.restoring.set(false);
        });
    }
}
