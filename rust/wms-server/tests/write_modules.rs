//! Unit tests for the per-module write gate. Kept in a separate file so the
//! process environment of the integration suite cannot influence the result.

use wms_server::config as wms_config;

#[test]
fn empty_set_means_all_modules_are_allowed() {
    let modules = wms_config::WriteModules::from_names(&[]);
    assert!(modules.allows(wms_config::WriteModules::MATERIALS));
    assert!(modules.allows(wms_config::WriteModules::QC));
}

#[test]
fn named_set_only_enables_listed_modules() {
    let modules = wms_config::WriteModules::from_names(&[wms_config::WriteModules::MATERIALS]);
    assert!(modules.allows(wms_config::WriteModules::MATERIALS));
    assert!(!modules.allows(wms_config::WriteModules::QC));
    assert!(!modules.allows("not_a_module"));
}

#[test]
fn unknown_names_from_env_are_ignored() {
    // Set a value that is definitely not a module; everything else stays OFF
    // except the known name, and an unknown name must never survive.
    let modules = wms_config::WriteModules::from_csv("materials, not_a_module");
    assert!(modules.allows(wms_config::WriteModules::MATERIALS));
    assert!(!modules.allows(wms_config::WriteModules::TASKS));
    assert!(!modules.allows("not_a_module"));
}
