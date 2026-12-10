use std::time::Duration;

use dioxus::prelude::*;

use super::AUDIT_LIMIT;
use super::bridge::{
    block_admin_roles, block_admins, block_audit_page, block_backups, block_health, block_machine,
    block_members, block_my_admin, block_pick_roles, block_pick_users, block_projects,
    block_projects_of_user, block_roles, block_sessions, block_stats, block_status, block_users,
    block_ws_audit,
};
use super::state::UiState;
use crate::platform::MachineHealth;

impl UiState {
    pub(super) fn refresh_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        let config = manager.config().clone();
        spawn(async move {
            match block_status(manager.clone()).await {
                Ok(value) => self.status.set(Some(value)),
                Err(message) => self.push_toast(message, true),
            }
            let for_stats = manager.clone();
            spawn(async move {
                match block_stats(for_stats).await {
                    Ok(value) => self.stats.set(Some(value)),
                    Err(message) => self.push_toast(message, true),
                }
            });
            let for_me = manager.clone();
            spawn(async move {
                match block_my_admin(for_me).await {
                    Ok(value) => self.my_admin.set(value),
                    Err(message) => self.push_toast(message, true),
                }
            });
            self.health.set(Some(block_health(config).await));
            let first = block_machine().await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let second = block_machine().await;
            self.machine.set(Some(MachineHealth {
                cpu_percent: second.cpu_percent.or(first.cpu_percent),
                ..second
            }));
        });
    }

    pub(super) fn load_audit_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        let query = (self.audit_query)();
        let page_no = (self.audit_page_no)();
        spawn(async move {
            match block_audit_page(manager, query, page_no).await {
                Ok(page) => {
                    self.audit_entries.set(page.items.clone());
                    self.audit_page.set(Some(page));
                    self.audit_loaded.set(true);
                }
                Err(message) => {
                    self.audit_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_admins_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_admins(manager).await {
                Ok(records) => {
                    self.admins.set(records);
                    self.admins_loaded.set(true);
                }
                Err(message) => {
                    self.admins_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
        let for_roles = self.service.read().clone();
        if let Some(manager) = for_roles {
            spawn(async move {
                match block_admin_roles(manager).await {
                    Ok(roles) => self.admin_roles.set(roles),
                    Err(message) => self.push_toast(message, true),
                }
            });
        }
    }

    pub(super) fn load_backups_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_backups(manager).await {
                Ok(records) => {
                    self.backups.set(records);
                    self.backups_loaded.set(true);
                }
                Err(message) => {
                    self.backups_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_projects_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_projects(manager).await {
                Ok(list) => {
                    if (self.member_project)().is_none()
                        && let Some(first) = list.first()
                    {
                        self.member_project.set(Some(first.id));
                        self.members.set(Vec::new());
                        self.members_loaded.set(false);
                    }
                    self.projects.set(list);
                    self.projects_loaded.set(true);
                }
                Err(message) => {
                    self.projects_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_user_projects_now(mut self, user_id: i64) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_projects_of_user(manager, user_id).await {
                Ok(projects) => {
                    self.member_user_projects.set(projects);
                    self.member_user_projects_loaded.set(true);
                }
                Err(message) => self.push_toast(message, true),
            }
        });
    }

    pub(super) fn load_pickers_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_pick_users(manager.clone()).await {
                Ok(list) => self.pick_users.set(list),
                Err(message) => self.push_toast(message, true),
            }
            match block_pick_roles(manager).await {
                Ok(list) => self.pick_roles.set(list),
                Err(message) => self.push_toast(message, true),
            }
            self.pickers_loaded.set(true);
        });
    }

    pub(super) fn load_members_now(mut self, project_id: i64) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_members(manager, project_id).await {
                Ok(list) => {
                    self.members.set(list);
                    self.members_loaded.set(true);
                }
                Err(message) => {
                    self.members_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_roles_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_roles(manager).await {
                Ok(records) => {
                    self.roles.set(records);
                    self.roles_loaded.set(true);
                }
                Err(message) => {
                    self.roles_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_users_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        spawn(async move {
            match block_users(manager).await {
                Ok(records) => {
                    self.users.set(records);
                    self.users_loaded.set(true);
                }
                Err(message) => {
                    self.users_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_sessions_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        let user_id = (self.session_user_filter)().map(|(id, _)| id);
        spawn(async move {
            match block_sessions(manager, user_id).await {
                Ok(records) => {
                    self.sessions.set(records);
                    self.sessions_loaded.set(true);
                }
                Err(message) => {
                    self.sessions_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn load_ws_audit_now(mut self) {
        let Some(manager) = self.service.read().clone() else {
            return;
        };
        let entity = (self.ws_entity)();
        let query = (self.ws_query)();
        spawn(async move {
            match block_ws_audit(manager, Some(entity), Some(query), 1, AUDIT_LIMIT).await {
                Ok(page) => {
                    self.ws_audit.set(Some(page));
                    self.ws_audit_loaded.set(true);
                }
                Err(message) => {
                    self.ws_audit_loaded.set(true);
                    self.push_toast(message, true);
                }
            }
        });
    }

    pub(super) fn reload_members_page(self) {
        self.load_projects_now();
        self.load_pickers_now();
        if let Some(project_id) = (self.member_project)() {
            self.load_members_now(project_id);
        }
    }
}
