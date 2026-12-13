//! Extra windows of the desktop app.
//!
//! <para>One process, several windows: each window is its own `VirtualDom` with
//! its own route, so two registers can sit side by side on two monitors while
//! the person works in both. What must NOT be duplicated is the working state:
//! the API client (with its refresh and drain locks) and the SQLite outbox are
//! shared through [`AppServices`], installed once by the main window after a
//! project is chosen.</para>
//!
//! <para>Signals cannot cross a window boundary (a `Signal` belongs to one
//! `VirtualDom`), so the only things shared are plain services and one broadcast
//! channel: a window that saves something tells the others, and a window whose
//! screen is showing old rows re-mounts that screen to reload.</para>

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

use dioxus::prelude::*;
use tokio::sync::broadcast;
use wms_api::WmsApi;
use wms_contract::ProjectSummary;
use wms_storage::SqliteStore;

use crate::ui::Route;
use crate::{ScreenProps, screen};

/// The serial of the window that owns the login and the project gate.
pub(crate) const MAIN_WINDOW: u64 = 0;

/// Clipboard feedback is local to this window and never broadcasts a data change.
#[derive(Clone, Copy)]
pub(crate) struct ClipboardNotice(pub(crate) EventHandler<String>);

/// What one window tells the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowEventKind {
    /// A write landed (or the queue drained): re-read what is on screen.
    Data,
    /// The session ended: every secondary window closes itself.
    CloseAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowEvent {
    /// The window that caused it. A window ignores its own events: its screen
    /// already reloaded itself after the write.
    pub(crate) source: u64,
    pub(crate) kind: WindowEventKind,
}

/// What every window of this process shares. Cheap to clone (handles only).
#[derive(Clone)]
pub(crate) struct AppServices {
    pub(crate) api: std::sync::Arc<WmsApi>,
    pub(crate) store: std::sync::Arc<SqliteStore>,
    pub(crate) project: ProjectSummary,
    pub(crate) user_id: i64,
}

static SERVICES: OnceLock<RwLock<Option<AppServices>>> = OnceLock::new();
static EVENT_SENDER: OnceLock<broadcast::Sender<WindowEvent>> = OnceLock::new();
static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);

/// The one broadcast channel every window speaks on.
///
/// <para>Static on purpose: a channel created in a component body is recreated
/// on every render, so senders from a fresh render would talk to a channel no
/// receiver listens to. One process has one set of windows, so one channel.</para>
pub(crate) fn event_sender() -> broadcast::Sender<WindowEvent> {
    EVENT_SENDER
        .get_or_init(|| broadcast::channel(64).0)
        .clone()
}

fn services_cell() -> &'static RwLock<Option<AppServices>> {
    SERVICES.get_or_init(|| RwLock::new(None))
}

/// Publish the services the main window has, so a new window can find them.
pub(crate) fn install(services: AppServices) {
    if let Ok(mut slot) = services_cell().write() {
        *slot = Some(services);
    }
}

/// The services of this process, if a project is open.
pub(crate) fn current() -> Option<AppServices> {
    services_cell()
        .read()
        .ok()
        .and_then(|slot| slot.as_ref().cloned())
}

/// Forget the services: the next person signs in from scratch, and any window
/// still open has nothing to show.
pub(crate) fn clear() {
    if let Ok(mut slot) = services_cell().write() {
        *slot = None;
    }
}

/// What one window does with an event from the bus.
#[derive(Debug, PartialEq, Eq)]
enum EventAction {
    /// The window that caused it already reloaded itself.
    Ignore,
    /// Some other window saved something: reload what this one shows.
    Reload,
    /// The session ended: this window closes itself.
    Close,
}

fn event_action(serial: u64, event: WindowEvent) -> EventAction {
    if event.source == serial {
        return EventAction::Ignore;
    }
    match event.kind {
        WindowEventKind::Data => EventAction::Reload,
        WindowEventKind::CloseAll => EventAction::Close,
    }
}

/// The title of a secondary window: the screen it shows, and the project it
/// belongs to (the popup has no sidebar to say either).
pub(crate) fn window_title(route: Route) -> String {
    match current() {
        Some(services) => format!("WMS · {} · {}", route.label(), services.project.code),
        None => format!("WMS · {}", route.label()),
    }
}

/// Open `route` in a window of its own.
///
/// <para>`new_window` is a future because WebView2 does not allow creating a
/// window from inside a webview callback (Dioxus runs event handlers
/// synchronously in one), so it is awaited from a spawned task.</para>
pub(crate) fn open_window(route: Route) {
    if current().is_none() {
        return;
    }
    let serial = NEXT_WINDOW.fetch_add(1, Ordering::Relaxed);
    let dom = VirtualDom::new_with_props(SecondaryApp, SecondaryProps { route, serial });
    let config = crate::secondary_config(route);
    let host = dioxus::desktop::window();
    spawn(async move {
        let _window = host.new_window(dom, config).await;
    });
}

#[derive(Props, Clone, PartialEq)]
struct SecondaryProps {
    route: Route,
    serial: u64,
}

/// The root of a secondary window: the same screen component the main window
/// renders, with no frame of its own.
///
/// <para>There is no route switcher and no Close button: the window's own title
/// bar carries the X, and a popped-out tab IS its screen - to see another one,
/// pop that one out from the main window. Links inside a screen (the dashboard
/// tiles, the evidence button) still move this window, and the title follows.</para>
#[component]
fn SecondaryApp(props: SecondaryProps) -> Element {
    let Some(services) = current() else {
        return rsx! {
            div { class: "page",
                p { "This window has no open project. Close it and open a new one from the main window." }
            }
        };
    };
    let project = services.project.clone();
    let serial = props.serial;
    let host = dioxus::desktop::window();
    let mut route = use_signal(|| props.route);
    let api = use_signal(|| services.api.clone());
    let store = use_signal(|| services.store.clone());
    let user_id = services.user_id;
    let mut notice = use_signal(|| None::<(String, bool)>);
    // A screen is re-mounted (not just re-rendered) when the data changed
    // elsewhere: every screen owns its loaders and caches behind its own hooks,
    // so a fresh instance is the one reload every screen understands without a
    // new prop on twelve components.
    let mut tick = use_signal(|| 0u32);
    let mut receiver = Some(event_sender().subscribe());
    let host_for_events = host.clone();
    use_future(move || {
        let mut receiver = receiver.take();
        let host = host_for_events.clone();
        async move {
            let Some(receiver) = receiver.as_mut() else {
                return;
            };
            loop {
                match receiver.recv().await {
                    Ok(event) => match event_action(serial, event) {
                        EventAction::Ignore => {}
                        EventAction::Reload => tick += 1,
                        EventAction::Close => {
                            host.close();
                            break;
                        }
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    use_context_provider(|| {
        ClipboardNotice(EventHandler::new(move |text: String| {
            notice.set(Some((text, false)));
        }))
    });

    let title_route = route();
    // The same wake-up the main window sends from its notice handler: a save
    // here must refresh the window on the other monitor too.
    let events = event_sender();
    let host_for_links = host.clone();

    let screen_props = ScreenProps {
        project_code: project.code.clone(),
        api,
        store,
        user_id,
        on_error: EventHandler::new(move |message: String| notice.set(Some((message, true)))),
        on_notice: EventHandler::new(move |message: String| {
            notice.set(Some((message, false)));
            let _ = events.send(WindowEvent {
                source: serial,
                kind: WindowEventKind::Data,
            });
        }),
        // Links inside a screen still move this window; its title follows so
        // the window is never named after a screen it stopped showing.
        on_route: EventHandler::new(move |next: Route| {
            route.set(next);
            host_for_links.window.set_title(&window_title(next));
        }),
        on_pending: EventHandler::new(|_: usize| {}),
        on_blocked: EventHandler::new(|_: usize| {}),
        on_open_evidence: EventHandler::new(move |_| route.set(Route::Quality)),
        on_open_ndt: EventHandler::new(move |_| route.set(Route::NdtRequests)),
        // A popped-out screen does not offer to pop itself out again.
        on_pop_out: None,
    };

    rsx! {
        div { class: "pop-page",
            if let Some((message, is_error)) = notice() {
                div { class: if is_error { "banner blocked" } else { "banner" }, role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{message}" }
                    span { class: "spacer" }
                    button { class: "btn ghost sm", onclick: move |_| notice.set(None), "Dismiss" }
                }
            }
            // Same frame the main window's shell gives a screen: a grid is a
            // full-height work surface, everything else is a padded page.
            main {
                class: if title_route.is_grid_page() { "page page-grid" } else { "page" },
                // A one-item keyed list: a changed key rebuilds the screen
                // (and reloads it), which is what a data change elsewhere
                // asks for.
                for generation in [tick()] {
                    div { key: "{title_route:?}-{generation}", style: "display: contents",
                        {screen(title_route, screen_props.clone())}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_ignores_its_own_events_and_acts_on_the_others() {
        let data = |source| WindowEvent {
            source,
            kind: WindowEventKind::Data,
        };
        let closing = |source| WindowEvent {
            source,
            kind: WindowEventKind::CloseAll,
        };
        assert_eq!(event_action(3, data(3)), EventAction::Ignore);
        assert_eq!(event_action(3, data(0)), EventAction::Reload);
        assert_eq!(event_action(0, closing(0)), EventAction::Ignore);
        assert_eq!(event_action(3, closing(0)), EventAction::Close);
    }
}
