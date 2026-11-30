use std::collections::BTreeSet;

pub const DASHBOARD_VIEW: &str = "dashboard.view";
pub const SERVERS_VIEW: &str = "servers.view";
pub const SERVERS_CONTROL: &str = "servers.control";
pub const MEMBERS_MANAGE: &str = "members.manage";
pub const ROLES_MANAGE: &str = "roles.manage";
pub const USERS_MANAGE: &str = "users.manage";
pub const ADMINS_MANAGE: &str = "admins.manage";
pub const SESSIONS_VIEW: &str = "sessions.view";
pub const AUDIT_VIEW: &str = "audit.view";
pub const BACKUP_MANAGE: &str = "backup.manage";
pub const SETTINGS_UPDATE: &str = "settings.update";

pub const ALL_PERMISSIONS: [&str; 11] = [
    DASHBOARD_VIEW,
    SERVERS_VIEW,
    SERVERS_CONTROL,
    MEMBERS_MANAGE,
    ROLES_MANAGE,
    USERS_MANAGE,
    ADMINS_MANAGE,
    SESSIONS_VIEW,
    AUDIT_VIEW,
    BACKUP_MANAGE,
    SETTINGS_UPDATE,
];

/// Unknown database keys are discarded instead of becoming grants.
pub fn effective_permissions(
    is_superadmin: bool,
    role_permissions: impl IntoIterator<Item = String>,
    direct_permissions: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    if is_superadmin {
        return ALL_PERMISSIONS
            .iter()
            .map(|key| (*key).to_string())
            .collect();
    }
    role_permissions
        .into_iter()
        .chain(direct_permissions)
        .filter(|key| ALL_PERMISSIONS.contains(&key.as_str()))
        .collect()
}

pub fn can(permissions: &BTreeSet<String>, key: &str) -> bool {
    ALL_PERMISSIONS.contains(&key) && permissions.contains(key)
}

/// Count before weakening: a second admin must already be active.
pub fn can_deactivate(
    target_is_superadmin: bool,
    target_is_active: bool,
    actor_is_target: bool,
    active_superadmin_count: u32,
) -> bool {
    !actor_is_target && (!target_is_superadmin || !target_is_active || active_superadmin_count > 1)
}

pub fn can_drop_superadmin(
    target_is_superadmin: bool,
    actor_is_target: bool,
    active_superadmin_count: u32,
) -> bool {
    !actor_is_target && (!target_is_superadmin || active_superadmin_count > 1)
}

pub const MAX_FAILED_ATTEMPTS: u32 = 5;
pub const LOCKOUT_SECONDS: i64 = 900;

pub fn should_lock(failed_attempts: u32) -> bool {
    failed_attempts >= MAX_FAILED_ATTEMPTS
}

/// A grant change is an access change: every session of that admin must be
/// revoked so a token minted under the old grant set cannot keep using it.
/// Mirrors AdminUsersService.SameSet + accessChanged in the panel.
pub fn grants_changed(
    disabling: bool,
    dropping_super: bool,
    previous_roles: &std::collections::BTreeSet<i64>,
    next_roles: &std::collections::BTreeSet<i64>,
    previous_direct: &std::collections::BTreeSet<String>,
    next_direct: &std::collections::BTreeSet<String>,
) -> bool {
    disabling || dropping_super || previous_roles != next_roles || previous_direct != next_direct
}

/// Only a SuperAdmin may mint another SuperAdmin. Dropping the flag is covered
/// by can_drop_superadmin and the last-active guard, not by this decision.
pub fn can_grant_superadmin(
    actor_is_superadmin: bool,
    target_is_superadmin: bool,
    next_is_superadmin: bool,
) -> bool {
    next_is_superadmin && !target_is_superadmin && actor_is_superadmin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_catalogue_matches_the_dotnet_panel_permission_keys() {
        // The nine keys WMS.Admin/Security/PanelPermission.cs assigns. Unknown
        // rows in admin_role_permission are ignored by BOTH servers.
        let dotnet_keys = [
            DASHBOARD_VIEW,
            SERVERS_VIEW,
            SERVERS_CONTROL,
            MEMBERS_MANAGE,
            ROLES_MANAGE,
            USERS_MANAGE,
            ADMINS_MANAGE,
            SESSIONS_VIEW,
            AUDIT_VIEW,
        ];
        for key in dotnet_keys {
            assert!(ALL_PERMISSIONS.contains(&key), "missing panel key {key}");
        }
        let effective = effective_permissions(
            false,
            dotnet_keys.iter().map(|key| (*key).to_string()),
            ["invented.grant".into()],
        );
        assert_eq!(effective.len(), 9);
        assert!(!can(&effective, "invented.grant"));
        assert!(can(&effective, MEMBERS_MANAGE));
        assert!(can(&effective, ROLES_MANAGE));
        assert!(can(&effective, SESSIONS_VIEW));

        // Two keys are manager-only extensions, not .NET panel permissions.
        assert!(can(
            &effective_permissions(true, Vec::<String>::new(), Vec::<String>::new()),
            BACKUP_MANAGE
        ));
        assert!(can(
            &effective_permissions(true, Vec::<String>::new(), Vec::<String>::new()),
            SETTINGS_UPDATE
        ));
    }

    #[test]
    fn superadmin_gets_only_catalogue_permissions() {
        let permissions =
            effective_permissions(true, Vec::<String>::new(), ["invented.grant".into()]);
        assert!(permissions.contains(SERVERS_CONTROL));
        assert!(!permissions.contains("invented.grant"));
    }

    #[test]
    fn unknown_rows_never_grant_access() {
        let permissions =
            effective_permissions(false, ["servers.control".into()], ["unknown".into()]);
        assert!(can(&permissions, SERVERS_CONTROL));
        assert!(!can(&permissions, "unknown"));
    }

    #[test]
    fn last_active_superadmin_cannot_be_disabled_or_demoted() {
        assert!(!can_deactivate(true, true, false, 1));
        assert!(!can_drop_superadmin(true, false, 1));
        assert!(can_deactivate(true, true, false, 2));
        assert!(can_drop_superadmin(true, false, 2));
    }

    #[test]
    fn nobody_can_disable_or_demote_their_own_account() {
        assert!(!can_deactivate(false, true, true, 10));
        assert!(!can_drop_superadmin(true, true, 10));
    }

    #[test]
    fn inactive_superadmin_is_not_part_of_the_last_admin_guard() {
        assert!(can_deactivate(true, false, false, 1));
        // Demotion changes the role even when the account is inactive, so it
        // still needs another active SuperAdmin when this is the last one.
        assert!(!can_drop_superadmin(true, false, 1));
    }

    #[test]
    fn lockout_starts_at_five_failures() {
        assert!(!should_lock(4));
        assert!(should_lock(5));
        assert_eq!(LOCKOUT_SECONDS, 15 * 60);
    }
    #[test]
    fn grant_changes_revoke_sessions_but_reordering_does_not() {
        use std::collections::BTreeSet;
        let roles: BTreeSet<i64> = [2, 1].into_iter().collect();
        let direct: BTreeSet<String> = ["servers.view".into()].into_iter().collect();
        assert!(!grants_changed(
            false, false, &roles, &roles, &direct, &direct
        ));
        let more_roles: BTreeSet<i64> = [1, 2, 3].into_iter().collect();
        assert!(grants_changed(
            false,
            false,
            &roles,
            &more_roles,
            &direct,
            &direct
        ));
        assert!(grants_changed(
            true, false, &roles, &roles, &direct, &direct
        ));
        assert!(grants_changed(
            false, true, &roles, &roles, &direct, &direct
        ));
    }

    #[test]
    fn only_a_superadmin_mints_another_superadmin() {
        assert!(can_grant_superadmin(true, false, true));
        assert!(!can_grant_superadmin(false, false, true));
        assert!(!can_grant_superadmin(true, true, true));
        assert!(!can_grant_superadmin(true, false, false));
    }
}
