use std::path::Path;

use dioxus::prelude::*;
use wms_core::manager::config::ManagerConfig;
use wms_core::security::AppRole;

use super::bridge::{WorkOutcome, block_admin_grants};
use super::context::PageActions;
use super::navigation::{AppConfirm, Route};
use super::state::UiState;
use crate::core::{self, BackupOptions};
use crate::service::ManagerService;

impl UiState {
    pub(super) fn on_stop_confirmed(self) {
        self.run(
            "stop",
            Box::new(|mut manager: ManagerService| {
                let result = manager.stop_server().map_err(|error| error.to_string());
                (manager, WorkOutcome::from_result(result))
            }),
        );
    }

    pub(super) fn on_restart_confirmed(self) {
        self.run(
            "restart",
            Box::new(|mut manager: ManagerService| {
                // Restart is stop + a manager-owned start so closing the window
                // still stops the server it started.
                let stopped = manager.stop_server().map_err(|error| error.to_string());
                match stopped {
                    Err(message) => (
                        manager,
                        WorkOutcome::error(format!("Restart stopped early: {message}")),
                    ),
                    Ok(message) => {
                        match manager.start_server().map_err(|error| error.to_string()) {
                            Ok(started) => {
                                (manager, WorkOutcome::ok(format!("{message} {started}")))
                            }
                            Err(error) => (
                                manager,
                                WorkOutcome::error(format!(
                                    "{message}, but the start failed: {error}"
                                )),
                            ),
                        }
                    }
                }
            }),
        );
    }

    pub(super) fn build_page_actions(mut self) -> PageActions {
        PageActions {
            on_refresh: EventHandler::new(move |_| self.refresh_now()),
            on_start: EventHandler::new(move |_| {
                self.run(
                    "start",
                    Box::new(|mut manager: ManagerService| {
                        let result = manager.start_server().map_err(|error| error.to_string());
                        (manager, WorkOutcome::from_result(result))
                    }),
                );
            }),
            on_stop: EventHandler::new(move |_| self.confirm.set(Some(AppConfirm::StopServer))),
            on_restart: EventHandler::new(move |_| {
                self.confirm.set(Some(AppConfirm::RestartServer))
            }),
            on_pg_start: EventHandler::new(move |_| {
                self.run(
                    "pg.control",
                    Box::new(move |manager: ManagerService| {
                        let result = manager
                            .control_postgres(core::ServiceCommand::Start)
                            .map(|value| value.message);
                        let mut outcome =
                            WorkOutcome::from_result(result.map_err(|error| error.to_string()));
                        outcome.refresh_status = true;
                        (manager, outcome)
                    }),
                );
            }),
            on_pg_stop: EventHandler::new(move |_| {
                self.run(
                    "pg.control",
                    Box::new(move |manager: ManagerService| {
                        let result = manager
                            .control_postgres(core::ServiceCommand::Stop)
                            .map(|value| value.message);
                        let mut outcome =
                            WorkOutcome::from_result(result.map_err(|error| error.to_string()));
                        outcome.refresh_status = true;
                        (manager, outcome)
                    }),
                );
            }),
            on_save_config: EventHandler::new(move |config: ManagerConfig| {
                self.run(
                    "settings.save",
                    Box::new(move |mut manager: ManagerService| {
                        let result = manager
                            .save_config(config)
                            .map_err(|error| error.to_string())
                            .map(|()| "Configuration saved.".to_string());
                        (manager, WorkOutcome::from_result(result))
                    }),
                );
            }),
            on_create_backup: EventHandler::new(move |(database, production): (String, bool)| {
                self.run(
                    "backup",
                    Box::new(move |mut manager: ManagerService| {
                        let result = manager
                            .create_backup(&BackupOptions {
                                database_name: database.clone(),
                                production_confirmed: production,
                            })
                            .map(|record| format!("Backup created: {}", record.file_path))
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::from_result(result);
                        if !outcome.is_error {
                            outcome.reload_backups = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_restore_clone: EventHandler::new(move |(backup, target): (String, String)| {
                self.run(
                    "restore",
                    Box::new(move |mut manager: ManagerService| {
                        let result = manager
                            .restore_to_clone(&target, Path::new(&backup))
                            .map_err(|error| error.to_string());
                        (manager, WorkOutcome::from_result(result))
                    }),
                );
            }),
            on_verify_backup: EventHandler::new(move |path: String| {
                self.run(
                    "verify",
                    Box::new(move |manager: ManagerService| {
                        // A hash mismatch is a finding, not a success: it gets
                        // the red toast even though the command itself ran.
                        let outcome = match manager
                            .verify_backup(Path::new(&path))
                            .map_err(|error| error.to_string())
                        {
                            Ok(true) => WorkOutcome::ok(format!(
                                "SHA-256 matches the recorded value for {path}."
                            )),
                            Ok(false) => WorkOutcome::error(format!(
                                "SHA-256 DOES NOT match the recorded value for {path} — the file changed."
                            )),
                            Err(message) => WorkOutcome::error(message),
                        };
                        (manager, outcome)
                    }),
                );
            }),
            on_reload_backups: EventHandler::new(move |_| self.load_backups_now()),
            on_reload_audit: EventHandler::new(move |_| self.load_audit_now()),
            on_search_audit: EventHandler::new(move |(query, page): (String, u32)| {
                self.audit_query.set(query);
                self.audit_page_no.set(page);
                self.load_audit_now();
            }),
            on_reload_ws_audit: EventHandler::new(move |_| self.load_ws_audit_now()),
            on_search_ws: EventHandler::new(move |(entity, query): (String, String)| {
                self.ws_entity.set(entity);
                self.ws_query.set(query);
                self.load_ws_audit_now();
            }),
            on_reload_admins: EventHandler::new(move |_| self.load_admins_now()),
            on_create_admin: EventHandler::new(
                move |(name, pass, display, superadmin): (String, String, String, bool)| {
                    self.run(
                        "admins.create",
                        Box::new(move |manager: ManagerService| {
                            let mut db = manager.db().clone();
                            let result = db
                                .create_admin(manager.session(), &name, &pass, &display, superadmin)
                                .map(|id| format!("Admin #{id} created."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::from_result(result);
                            if !outcome.is_error {
                                outcome.reload_admins = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_set_admin_active: EventHandler::new(
                move |(id, display, active, superadmin): (i64, String, bool, bool)| {
                    self.run(
                        "admins.update",
                        Box::new(move |manager: ManagerService| {
                            let mut db = manager.db().clone();
                            let result = db
                                .update_admin(manager.session(), id, &display, active, superadmin)
                                .map(|()| format!("Admin #{id} updated."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::from_result(result);
                            if !outcome.is_error {
                                outcome.reload_admins = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_set_admin_super: EventHandler::new(
                move |(id, display, superadmin, active): (i64, String, bool, bool)| {
                    self.run(
                        "admins.update",
                        Box::new(move |manager: ManagerService| {
                            let mut db = manager.db().clone();
                            let result = db
                                .update_admin(manager.session(), id, &display, active, superadmin)
                                .map(|()| format!("Admin #{id} updated."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::from_result(result);
                            if !outcome.is_error {
                                outcome.reload_admins = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_edit_admin_display: EventHandler::new(
                move |(id, display, active, superadmin): (i64, String, bool, bool)| {
                    self.run(
                        "admins.update",
                        Box::new(move |manager: ManagerService| {
                            let mut db = manager.db().clone();
                            let result = db
                                .update_admin(manager.session(), id, &display, active, superadmin)
                                .map(|()| format!("Admin #{id} display name updated."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_admins = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_reset_admin_password: EventHandler::new(move |(id, password): (i64, String)| {
                self.run(
                    "admins.reset-password",
                    Box::new(move |manager: ManagerService| {
                        let mut db = manager.db().clone();
                        let result = db
                            .reset_admin_password(manager.session(), id, &password)
                            .map(|()| format!("Admin #{id} password reset; all sessions revoked."))
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::governance(result);
                        if !outcome.is_error {
                            outcome.reload_admins = true;
                            outcome.reload_sessions = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_unlock_admin: EventHandler::new(move |id: i64| {
                self.run(
                    "admins.unlock",
                    Box::new(move |manager: ManagerService| {
                        let db = manager.db().clone();
                        let result = db
                            .unlock_admin(manager.session(), id)
                            .map(|()| format!("Admin #{id} unlocked."))
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::governance(result);
                        if !outcome.is_error {
                            outcome.reload_admins = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_open_grants: EventHandler::new(move |target_id: i64| {
                let Some(manager) = self.service.read().clone() else {
                    return;
                };
                spawn(async move {
                    match block_admin_grants(manager, target_id).await {
                        Ok(grants) => self.grants_editor.set(Some((
                            target_id,
                            grants.roles,
                            grants.direct_permissions,
                        ))),
                        Err(message) => self.push_toast(message, true),
                    }
                });
            }),
            on_save_grants: EventHandler::new(
                move |(target_id, roles, permissions): (i64, Vec<i64>, Vec<String>)| {
                    self.run(
                        "admins.grants",
                        Box::new(move |manager: ManagerService| {
                            let mut db = manager.db().clone();
                            let result = db
                                .set_admin_grants(
                                    manager.session(),
                                    target_id,
                                    &roles,
                                    &permissions,
                                )
                                .map(|()| format!("Admin #{target_id} grants updated."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::from_result(result);
                            if !outcome.is_error {
                                outcome.reload_admins = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_close_grants: EventHandler::new(move |_| self.grants_editor.set(None)),
            on_select_member_project: EventHandler::new(move |project_id: i64| {
                if (self.member_project)() != Some(project_id) {
                    self.member_project.set(Some(project_id));
                    self.members.set(Vec::new());
                    self.members_loaded.set(false);
                }
            }),
            on_select_user_projects: EventHandler::new(move |user_id: i64| {
                self.load_user_projects_now(user_id);
            }),
            on_assign_member: EventHandler::new(
                move |(user_id, project_id, role_id): (i64, i64, i64)| {
                    self.run(
                        "members.assign",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let result = db
                                .upsert_membership(manager.session(), user_id, project_id, role_id)
                                .map(|()| {
                                    "Member assigned — the role applies to their very next request."
                                        .to_string()
                                })
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_projects = true;
                                outcome.reload_members = true;
                                outcome.reload_ws_audit = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_remove_member: EventHandler::new(move |(user_id, project_id): (i64, i64)| {
                self.run(
                    "members.remove",
                    Box::new(move |manager: ManagerService| {
                        let db = manager.db().clone();
                        let result = db
                            .remove_membership(manager.session(), user_id, project_id)
                            .map(|()| {
                                "Member removed — their project permissions stop applying immediately."
                                    .to_string()
                            })
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::governance(result);
                        if !outcome.is_error {
                            outcome.reload_projects = true;
                            outcome.reload_members = true;
                            outcome.reload_ws_audit = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_reload_members: EventHandler::new(move |_| self.reload_members_page()),
            on_reload_roles: EventHandler::new(move |_| self.load_roles_now()),
            on_create_role: EventHandler::new(
                move |(name, description, permissions): (String, String, Vec<String>)| {
                    self.run(
                        "roles.create",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let result = db
                                .create_app_role(
                                    manager.session(),
                                    &name,
                                    &description,
                                    &permissions,
                                )
                                .map(|id| format!("Role #{id} created."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_roles = true;
                                outcome.reload_ws_audit = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_update_role: EventHandler::new(
                move |(id, name, description, is_active, permissions): (
                    i64,
                    String,
                    String,
                    bool,
                    Vec<String>,
                )| {
                    self.run(
                        "roles.update",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let result = db
                                .update_app_role(
                                    manager.session(),
                                    id,
                                    &name,
                                    &description,
                                    is_active,
                                    &permissions,
                                )
                                .map(|()| {
                                    format!(
                                        "Role #{id} updated — every member holds the new permission set immediately."
                                    )
                                })
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_roles = true;
                                outcome.reload_ws_audit = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_delete_role: EventHandler::new(move |id: i64| {
                self.run(
                    "roles.delete",
                    Box::new(move |manager: ManagerService| {
                        let db = manager.db().clone();
                        let result = db
                            .delete_app_role(manager.session(), id)
                            .map(|()| format!("Role #{id} deleted."))
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::governance(result);
                        if !outcome.is_error {
                            outcome.reload_roles = true;
                            outcome.reload_ws_audit = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_reload_sessions: EventHandler::new(move |_| self.load_sessions_now()),
            on_revoke_app_session: EventHandler::new(
                move |(session_id, username): (i64, String)| {
                    self.run(
                        "sessions.revoke",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let result = db
                                .revoke_app_session(manager.session(), session_id)
                                .map(|()| {
                                    format!(
                                        "Session #{session_id} revoked — {username} is signed out on that device."
                                    )
                                })
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_sessions = true;
                                outcome.reload_ws_audit = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_clear_session_filter: EventHandler::new(move |_| {
                self.session_user_filter.set(None);
                self.sessions.set(Vec::new());
                self.sessions_loaded.set(false);
            }),
            on_reload_users: EventHandler::new(move |_| self.load_users_now()),
            on_create_app_user: EventHandler::new(
                move |(username, display, role, password): (String, String, AppRole, String)| {
                    self.run(
                        "users.create",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let result = db
                                .create_app_user(
                                    manager.session(),
                                    &username,
                                    &display,
                                    role,
                                    &password,
                                )
                                .map(|id| format!("App account #{id} created."))
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_users = true;
                                outcome.reload_ws_audit = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_update_app_user: EventHandler::new(
                move |(id, display, role, is_active): (i64, String, AppRole, bool)| {
                    self.run(
                        "users.update",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let outcome = match db.update_app_user(
                                manager.session(),
                                id,
                                &display,
                                role,
                                is_active,
                            ) {
                                Ok(core::AppUserUpdateOutcome::Updated) => {
                                    let mut ok = WorkOutcome::governance(Ok(format!(
                                        "App account #{id} updated."
                                    )));
                                    ok.reload_users = true;
                                    ok.reload_ws_audit = true;
                                    ok
                                }
                                Ok(core::AppUserUpdateOutcome::NotFound) => {
                                    WorkOutcome::governance(Err(format!(
                                        "App account #{id} no longer exists — refresh the list."
                                    )))
                                }
                                Ok(core::AppUserUpdateOutcome::WouldLockOutAdmins) => {
                                    WorkOutcome::governance(Err(
                                        "Refused: an active Admin account cannot be weakened while it is the only one — another active Admin must remain.".to_string(),
                                    ))
                                }
                                Err(error) => WorkOutcome::governance(Err(error.to_string())),
                            };
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_reset_app_user_password: EventHandler::new(
                move |(id, username, password): (i64, String, String)| {
                    self.run(
                        "users.reset",
                        Box::new(move |manager: ManagerService| {
                            let db = manager.db().clone();
                            let result = db
                                .set_app_user_password(manager.session(), id, &password)
                                .map(|()| {
                                    format!(
                                        "New password set for {username} — their old one stops working and their devices are signed out."
                                    )
                                })
                                .map_err(|error| error.to_string());
                            let mut outcome = WorkOutcome::governance(result);
                            if !outcome.is_error {
                                outcome.reload_users = true;
                                outcome.reload_sessions = true;
                                outcome.reload_ws_audit = true;
                            }
                            (manager, outcome)
                        }),
                    );
                },
            ),
            on_unlock_app_user: EventHandler::new(move |id: i64| {
                self.run(
                    "users.unlock",
                    Box::new(move |manager: ManagerService| {
                        let db = manager.db().clone();
                        let result = db
                            .unlock_app_user(manager.session(), id)
                            .map(|()| {
                                format!(
                                    "Account #{id} unlocked — sign-in attempts are counted from zero again."
                                )
                            })
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::governance(result);
                        if !outcome.is_error {
                            outcome.reload_users = true;
                            outcome.reload_ws_audit = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_revoke_app_user_sessions: EventHandler::new(move |(id, username): (i64, String)| {
                self.run(
                    "users.revoke",
                    Box::new(move |manager: ManagerService| {
                        let db = manager.db().clone();
                        let result = db
                            .revoke_all_app_sessions(manager.session(), id)
                            .map(|()| format!("Every live session of {username} was revoked."))
                            .map_err(|error| error.to_string());
                        let mut outcome = WorkOutcome::governance(result);
                        if !outcome.is_error {
                            outcome.reload_sessions = true;
                            outcome.reload_ws_audit = true;
                        }
                        (manager, outcome)
                    }),
                );
            }),
            on_view_user_sessions: EventHandler::new(move |(user_id, username): (i64, String)| {
                self.session_user_filter.set(Some((user_id, username)));
                self.sessions.set(Vec::new());
                self.sessions_loaded.set(false);
                self.route.set(Route::Sessions);
            }),
            on_change_own_password: EventHandler::new(move |(current, next): (String, String)| {
                self.run(
                    "my.password",
                    Box::new(move |manager: ManagerService| {
                        let db = manager.db().clone();
                        let result = db
                            .change_own_password(manager.session(), &current, &next)
                            .map(|()| {
                                "Password changed — every session has been revoked, so sign in again to continue."
                                    .to_string()
                            })
                            .map_err(|error| error.to_string());
                        (manager, WorkOutcome::governance(result))
                    }),
                );
            }),
        }
    }
}
