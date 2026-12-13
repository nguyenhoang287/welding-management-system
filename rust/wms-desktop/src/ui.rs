//! The pieces every screen is assembled from.
//!
//! Shared design-system pieces (`EmptyState`, `Forbidden`, `Icon`, `PageHead`,
//! `Toast`, `ToastItem`) are re-exported from `wms-ui`; desktop-specific shell,
//! controls, and calendar picker live in the submodules below.

mod controls;
mod date_field;
mod date_math;
mod modal_focus;
mod shell;

pub use controls::{FileZone, Select};
pub use date_field::DateField;
pub(crate) use modal_focus::focus_mounted_modal;
pub use shell::{Pill, Route, Shell, SkeletonRows, counted, debounce_search, page_count_for};
pub use wms_ui::{EmptyState, Forbidden, Icon, PageHead, Toast, ToastItem};
