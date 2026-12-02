//! The project permission catalogue and its pure decision rule.
//!
//! <para>The catalogue is CODE; the table is only an assignment. A key outside this
//! list is a refusal, not a pass-through — a stale or hand-edited row must not widen
//! what somebody may do. Reserved keys describe planned capabilities and remain
//! assignable for migration continuity, but they are not an enforced permission.</para>

use std::collections::BTreeMap;

pub const PROJECT_VIEW: &str = "project.view";
pub const PROJECT_EDIT: &str = "project.edit";
pub const DRAWING_VIEW: &str = "drawing.view";
pub const DRAWING_EDIT: &str = "drawing.edit";
pub const MATERIAL_VIEW: &str = "material.view";
pub const MATERIAL_EDIT: &str = "material.edit";
pub const WELDMAP_VIEW: &str = "weldmap.view";
pub const WELDMAP_EDIT: &str = "weldmap.edit";
pub const WELDMAP_IMPORT: &str = "weldmap.import";
pub const QUALITY_VIEW: &str = "quality.view";
pub const QUALITY_EDIT: &str = "quality.edit";
pub const QUALITY_APPROVE: &str = "quality.approve";
pub const PRODUCTION_VIEW: &str = "production.view";
/// Construction's half of the hand-over: declaring a work step done.
pub const PRODUCTION_SUBMIT: &str = "production.submit";
/// QC's half: accepting or rejecting a step that is waiting for inspection.
pub const PRODUCTION_JUDGE: &str = "production.judge";
/// The old single-voice key. Kept so stored assignments survive, but reserved:
/// it no longer grants either half of the hand-over.
pub const PRODUCTION_EDIT: &str = "production.edit";
pub const WPS_VIEW: &str = "wps.view";
pub const WPS_EDIT: &str = "wps.edit";
pub const PEOPLE_VIEW: &str = "people.view";
pub const PEOPLE_EDIT: &str = "people.edit";
pub const TASK_VIEW: &str = "task.view";
pub const TASK_EDIT: &str = "task.edit";
pub const EXPORT_RUN: &str = "export.run";

pub const ALL_KEYS: [&str; 23] = [
    PROJECT_VIEW,
    PROJECT_EDIT,
    DRAWING_VIEW,
    DRAWING_EDIT,
    MATERIAL_VIEW,
    MATERIAL_EDIT,
    WELDMAP_VIEW,
    WELDMAP_EDIT,
    WELDMAP_IMPORT,
    PRODUCTION_VIEW,
    PRODUCTION_SUBMIT,
    PRODUCTION_JUDGE,
    PRODUCTION_EDIT,
    QUALITY_VIEW,
    QUALITY_EDIT,
    QUALITY_APPROVE,
    WPS_VIEW,
    WPS_EDIT,
    PEOPLE_VIEW,
    PEOPLE_EDIT,
    TASK_VIEW,
    TASK_EDIT,
    EXPORT_RUN,
];

pub const RESERVED_KEYS: [&str; 9] = [
    PRODUCTION_EDIT,
    WELDMAP_EDIT,
    WPS_VIEW,
    WPS_EDIT,
    PEOPLE_VIEW,
    PEOPLE_EDIT,
    TASK_VIEW,
    TASK_EDIT,
    EXPORT_RUN,
];

pub fn is_known(key: &str) -> bool {
    ALL_KEYS.contains(&key)
}

pub fn is_reserved(key: &str) -> bool {
    RESERVED_KEYS.contains(&key)
}

pub fn is_enforced(key: &str) -> bool {
    is_known(key) && !is_reserved(key)
}

/// The display group is the prefix before the dot; a malformed key remains whole.
pub fn group_of(key: &str) -> &str {
    key.split_once('.')
        .filter(|(prefix, _)| !prefix.is_empty())
        .map_or(key, |(prefix, _)| prefix)
}

/// The decision, with no IO: the role held AT THIS PROJECT, not the account's global
/// role. No membership row means no permission, and an empty map is not "all".
pub fn allowed(
    is_admin: bool,
    membership_permissions: &BTreeMap<String, std::collections::BTreeSet<String>>,
    project_code: &str,
    permission_key: &str,
) -> bool {
    if is_admin {
        return true;
    }
    if !is_enforced(permission_key) || project_code.trim().is_empty() {
        return false;
    }
    membership_permissions
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(project_code))
        .is_some_and(|(_, keys)| keys.contains(permission_key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn map(code: &str, keys: &[&str]) -> BTreeMap<String, BTreeSet<String>> {
        BTreeMap::from([(
            code.to_string(),
            keys.iter()
                .map(|key| (*key).to_string())
                .collect::<BTreeSet<_>>(),
        )])
    }

    #[test]
    fn the_role_at_one_project_does_not_grant_another() {
        let grants = map("P-1", &[MATERIAL_VIEW]);
        assert!(allowed(false, &grants, "p-1", MATERIAL_VIEW));
        assert!(!allowed(false, &grants, "P-2", MATERIAL_VIEW));
        assert!(!allowed(false, &grants, "P-1", MATERIAL_EDIT));
    }

    #[test]
    fn an_unknown_key_is_a_refusal_not_a_pass_through() {
        let grants = map("P-1", &["made.up.permission"]);
        assert!(!allowed(false, &grants, "P-1", "made.up.permission"));
        assert!(!allowed(false, &BTreeMap::new(), "P-1", MATERIAL_VIEW));
    }

    #[test]
    fn a_reserved_key_is_assignable_but_not_enforced() {
        let grants = map("P-1", &[WELDMAP_EDIT]);
        assert!(is_known(WELDMAP_EDIT));
        assert!(is_reserved(WELDMAP_EDIT));
        assert!(!is_enforced(WELDMAP_EDIT));
        assert!(!allowed(false, &grants, "P-1", WELDMAP_EDIT));
    }

    #[test]
    fn an_admin_bypasses_the_project_role_map() {
        assert!(allowed(true, &BTreeMap::new(), "P-1", MATERIAL_EDIT));
    }
}
