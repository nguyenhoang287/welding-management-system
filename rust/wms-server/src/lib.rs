//! The Rust server — the second half of the strangler. Today it carries the pieces
//! that must agree with the .NET server byte for byte (the migration ledger, the
//! password format, the session token hash) plus the HTTP surface it needs to prove
//! that agreement against a real database.
//!
//! <para>Nothing here writes production data by default. The plan's rule is a shadow
//! read before any cutover: this server can answer the same reads as .NET and be
//! compared against it. The Materials write pilot is present for parity testing,
//! but is mounted only when `WMS_ENABLE_WRITES=true`; .NET remains the production
//! write owner until that gate is deliberately opened.</para>

//! ApiError can carry two large error maps on an import's refusal path. Boxing
//! that payload keeps the common handler result small without changing JSON.
#![allow(clippy::result_large_err)]

pub mod attachments;
pub mod audit;
pub mod auth;
pub mod bootstrap;
pub mod certificate_import;
pub mod changes;
pub mod config;
pub mod data_control;
pub mod data_control_import;
pub mod db;
pub mod error;
pub mod export_log;
pub mod field_sets;
pub mod http_errors;
pub mod idempotency;
pub mod materials;
pub mod migrations;
pub mod ndt_request;
pub mod notifications;
pub mod openapi;
pub mod permission_gate;
pub mod permissions;
pub mod production;
pub mod production_report;
pub mod qc;
pub mod qc_data;
pub mod qc_grid;
pub mod qc_import_service;
pub mod qc_requirements;
pub mod register_export;
pub mod register_import;
pub mod registers_write;
pub mod reports;
pub mod request_context;
pub mod routes;
pub mod security;
pub mod stage_import;
pub mod tasks;
pub mod users;
pub mod weld_summary;
pub mod welder_detail;
pub mod weldmap;
pub mod weldmap_import;
pub mod workforce;
pub mod wps;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use db::PgPool;

/// Everything a request needs, cloned into the state Axum hands each handler.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<config::Config>,
    /// Set by the shutdown signal before Axum stops accepting connections.
    /// `/readyz` reads it so a caller can tell "draining" from "database down".
    shutting_down: Arc<AtomicBool>,
}

impl AppState {
    pub fn new(pool: PgPool, config: config::Config) -> Self {
        Self {
            pool,
            config: Arc::new(config),
            shutting_down: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Flip the drain flag. Called once, by the signal future, before the
    /// listener stops accepting; every clone observes the same flag.
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }
}
