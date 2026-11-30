//! Pure administration rules shared by the Rust manager and its tests.
//!
//! This module deliberately performs no IO. A caller supplies observed process,
//! configuration and filesystem facts and receives a decision, so Windows APIs,
//! SQLite and filesystem bugs cannot quietly change the safety policy.

pub mod access;
pub mod backup;
pub mod config;
pub mod path;
pub mod process;
pub mod stats;

pub use access::{
    can, can_deactivate, can_drop_superadmin, can_grant_superadmin, effective_permissions,
    grants_changed, should_lock,
};
pub use backup::{
    BackupDecision, BackupRequest, PRODUCTION_DATABASE, RESTORE_DATABASE_PREFIX, RestoreDecision,
    RestoreRequest, decide_backup, decide_restore,
};
pub use config::{ConfigError, ManagerConfig, validate_config};
pub use process::{ProcessObservation, StartDecision, StartStatus, decide_start, decide_stop};
pub use stats::{CpuSample, cpu_percent, disk_percent, gib, zero_fill};
