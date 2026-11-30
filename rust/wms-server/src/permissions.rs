//! Compatibility facade for the shared project permission catalogue.
//!
//! <para>The catalogue and decision rule live in `wms-core` so the manager and the
//! server answer the same question. Keeping this module preserves the existing
//! server imports without creating a second copy of the rule.</para>

pub use wms_core::security::project_permissions::*;
