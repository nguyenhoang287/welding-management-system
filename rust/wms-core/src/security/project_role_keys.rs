/// Stable keys of the six seeded project roles. Display names may be renamed;
/// code that looks a role up must depend on these keys instead.
pub const PROJECT_MANAGER: &str = "project-manager";
pub const ENGINEER: &str = "engineer";
pub const QC: &str = "qc";
pub const WELDER: &str = "welder";
pub const VIEWER: &str = "viewer";
pub const OPERATOR_LEGACY: &str = "operator-legacy";

pub const ALL_KEYS: [&str; 6] = [
    PROJECT_MANAGER,
    ENGINEER,
    QC,
    WELDER,
    VIEWER,
    OPERATOR_LEGACY,
];

pub fn is_known(key: &str) -> bool {
    ALL_KEYS.contains(&key)
}
