//! WMS UI — the shared Dioxus design system for the Rust desktop clients.
//!
//! <para>Everything in this crate is PRESENTATION. Components hold no state
//! beyond the lifetime of one interaction (an open dialog, a popover), make no
//! requests, and know no domain types: data arrives as plain strings, tones
//! and closures, so the desktop client and the manager can share one shell
//! without sharing a contract.</para>
//!
//! <para>The design values live in `assets/tokens.css` (ported from the
//! .NET desktop's own tokens, extended with a spacing scale, the 40px control
//! height and the 240/64 shell widths) and the component classes in
//! `assets/app.css`. Both are embedded with `include_str!` — a stylesheet read
//! from disk at run time is a stylesheet somebody forgets to ship.</para>
//!
//! <para>Accessibility baseline baked into every component: keyboard focus is
//! visible via the global `:focus-visible` rule, destructive actions confirm
//! in a dialog (never a window confirm), colour never travels without words
//! (pills carry their label, banners their sentence), and all animation
//! respects `prefers-reduced-motion`.</para>

pub mod tokens;

mod controls;
mod data;
mod dialog;
mod feedback;
mod icon;
mod shell;

pub use controls::{Checkbox, Field, TextInput};
pub use data::{Card, Cell, MeterBar, PageHead, Pill, PillTone, Row, StatCard, Table, TrendChart};
pub use dialog::{ConfirmDialog, Dialog};
pub use feedback::{
    EmptyState, Forbidden, ServerBanner, Skeleton, Spinner, Toast, ToastItem, ToastStack,
};
pub use icon::{CATALOGUE, Icon};
pub use shell::{NavSpec, Shell, ShellGroup};
pub use tokens::{APP_CSS, TOKENS_CSS, all_css};
