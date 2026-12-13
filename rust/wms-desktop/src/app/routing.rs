//! Route-to-screen dispatch shared by the main window and popped-out windows.

use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;

use crate::ui::Route;
use crate::{
    dashboard, data_control, fit_up_report, ndt, production, qc, registers, visual_report,
    weld_summary, wps,
};

/// Everything a screen needs from the frame it is drawn in.
///
/// <para>The main window and a secondary one render the same screens with a
/// different frame around them (sidebar vs slim bar), so the route-to-screen
/// mapping lives in one function instead of two matches that could drift.</para>
#[derive(Clone)]
pub(crate) struct ScreenProps {
    pub(crate) project_code: String,
    pub(crate) api: Signal<Arc<WmsApi>>,
    pub(crate) store: Signal<Arc<SqliteStore>>,
    pub(crate) user_id: i64,
    pub(crate) on_error: EventHandler<String>,
    pub(crate) on_notice: EventHandler<String>,
    /// Route links inside a screen (the dashboard tiles, the evidence button).
    pub(crate) on_route: EventHandler<Route>,
    pub(crate) on_pending: EventHandler<usize>,
    pub(crate) on_blocked: EventHandler<usize>,
    pub(crate) on_open_evidence: EventHandler<()>,
    pub(crate) on_open_ndt: EventHandler<()>,
    /// Pop the screen being drawn out into a window of its own.
    pub(crate) on_pop_out: Option<EventHandler<()>>,
}

/// The screen behind one route.
pub(crate) fn screen(route: Route, props: ScreenProps) -> Element {
    let ScreenProps {
        project_code,
        api,
        store,
        user_id,
        on_error,
        on_notice,
        on_route,
        on_pending,
        on_blocked,
        on_open_evidence,
        on_open_ndt,
        on_pop_out,
    } = props;
    match route {
        Route::Dashboard => rsx! {
            dashboard::Dashboard {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_open_production: move |_| on_route.call(Route::Production),
                on_go: move |next: Route| on_route.call(next),
                on_pop_out,
            }
        },
        Route::DataControl => rsx! {
            data_control::DataControl {
                project_code: project_code.clone(),
                user_id,
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::Production => rsx! {
            production::Production {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_pending: move |count| on_pending.call(count),
                on_blocked: move |count| on_blocked.call(count),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
                on_open_evidence: move |_| on_open_evidence.call(()),
                on_open_ndt: move |_| on_open_ndt.call(()),
            }
        },
        Route::NdtRequests => rsx! {
            ndt::NdtReport {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::WeldSummary => rsx! {
            weld_summary::WeldSummary {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::WeldMap => rsx! {
            production::WeldMap {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::Quality => rsx! {
            qc::Quality {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                user_id,
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::Wps => rsx! {
            wps::Wps {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::FitUpReport => rsx! {
            fit_up_report::FitUpReport {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::VisualReport => rsx! {
            visual_report::VisualReport {
                project_code: project_code.clone(),
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
        Route::Drawings | Route::Materials | Route::Welders => rsx! {
            registers::Registers {
                key: "{route:?}",
                project_code: project_code.clone(),
                open_on: match route {
                    Route::Drawings => registers::RegisterKind::Drawings,
                    Route::Materials => registers::RegisterKind::Materials,
                    _ => registers::RegisterKind::Welders,
                },
                api: api.read().clone(),
                store: store.read().clone(),
                on_error: move |message| on_error.call(message),
                on_notice: move |message| on_notice.call(message),
                on_pop_out,
            }
        },
    }
}
