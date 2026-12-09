//! WMS desktop — the Rust client.
//!
//! <para>Three rules shape this file, and they are the same three the .NET client
//! follows:</para>
//!
//! 1. **Every write goes through the outbox.** A row typed during a network drop
//!    must reach the server later, exactly once. QC and stage writes therefore
//!    enqueue, drain, then reload — never call `create_*` straight from a button.
//! 2. **Every read that the screens show comes with a fallback to the local
//!    cache**, but ONLY on a transport failure. A 403, a 404 or a 500 is the
//!    server answering; serving yesterday's rows over an answer would hide the
//!    fact that access was withdrawn.
//! 3. **The shell does not render until there is a project.** Which project is
//!    open belongs to the session, not to the window: signing out forgets it, and
//!    the next sign-in goes through the gate again.

// Workshop machines get one window and no console. A `console`-subsystem build
// opens a black terminal beside the app (the flashing windows the user
// complained about), so release builds use the `windows` subsystem and all
// diagnostics go to `%LOCALAPPDATA%\WMS\logs\desktop.log` — see `logging.rs`.
// Debug builds, and the test harness built from this target, keep the console:
// a developer running from a terminal needs to read the panic live, and a test
// binary with no console would swallow its own results.
#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

mod clipboard;
mod dashboard;
mod data_control;
mod files;
mod fit_up_report;
mod grid;
mod logging;
mod ndt;
mod ndt_report;
mod pending;
#[allow(dead_code)]
mod pending_writes;
mod production;
mod production_sheet;
mod qc;
mod qc_grid;
mod qc_pending;
mod registers;
mod session;
#[cfg(test)]
mod style_contract;
mod today;
mod ui;
mod visual_report;
mod weld_map_filter;
mod weld_summary;
mod window;
mod wps;

use session::{StoredSession, clear as clear_session, load as load_session, save as save_session};
use ui::{Route, Shell};

/// The stylesheets are compiled INTO the binary, not read from disk at run time:
/// the app is shipped as one executable on machines where nobody will remember to
/// keep two files beside it.
///
/// <para>The TOKENS come from the shared `wms-ui` crate — the single source the
/// manager also builds on, so the two clients cannot drift apart on colour,
/// spacing or shell widths (the desktop's own copy was deleted; its values were
/// verified identical before the move, and `style_contract` pins them).</para>
///
/// <para>The component sheet stays local for now, deliberately: it carries the
/// desktop's 36px control metrics and the widgets only this client has (the
/// date grid, the weld-map filters, the project gate, the segmented control).
/// `wms_ui::all_css()` is therefore NOT the desktop's stylesheet — loading the
/// shared sheet here would either lose those widgets or fight it rule by rule
/// in the cascade. The shared pieces (tokens, icon set, plain feedback
/// components) migrate first; the sheet can follow the same incremental way
/// later.</para>
const APP_CSS: &str = include_str!("../assets/app.css");

fn api_base_url() -> String {
    std::env::var("WMS_API_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API.to_string())
}

const DEFAULT_API: &str = "http://127.0.0.1:5233";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_defaults_to_the_rust_server() {
        assert_eq!(DEFAULT_API, "http://127.0.0.1:5233");
    }
}

#[component]
fn App() -> Element {
    let username = use_signal(String::new);
    let password = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut projects = use_signal(Vec::<wms_contract::ProjectSummary>::new);
    let mut project = use_signal(|| None::<wms_contract::ProjectSummary>);
    let mut route = use_signal(|| Route::Dashboard);
    let mut pending_count = use_signal(|| 0usize);
    let mut blocked_count = use_signal(|| 0usize);
    let mut restoring = use_signal(|| false);
    let mut signing_in = use_signal(|| false);
    let mut storage_error = use_signal(|| None::<String>);

    // A missing credential store or an unreadable local database must not turn
    // into a white window. Keep the sign-in reachable and explain why offline
    // work is unavailable instead of panicking during the first render.
    // Opening SQLite (create_dir_all, PRAGMA, ALTER TABLE) is blocking file I/O,
    // so the first frame starts on an in-memory fallback and the persistent
    // store is opened on the blocking pool below.
    let fallback_store =
        Arc::new(SqliteStore::open_in_memory().expect("SQLite in-memory store must open"));
    let mut api = use_signal(|| match WmsApi::new(&api_base_url()) {
        Ok(client) => Arc::new(client),
        Err(failure) => {
            let message = format!("Server address is invalid: {failure}");
            tracing::error!(error = %failure, url = %api_base_url(), "invalid server address");
            error.set(Some(message.clone()));
            storage_error.set(Some(message));
            Arc::new(WmsApi::new(DEFAULT_API).expect("the built-in server address is valid"))
        }
    });
    let mut store = use_signal(|| fallback_store.clone());
    // Open the persistent queue off the render thread. A session restore may
    // install the signed-in user's store first, so only the still-fallback
    // signal is overwritten and only its failure is reported.
    use_future(move || {
        let fallback = fallback_store.clone();
        async move {
            match tokio::task::spawn_blocking(SqliteStore::open_default).await {
                Ok(Ok(local)) => {
                    let current_is_fallback = {
                        let current = store.read();
                        Arc::ptr_eq(&*current, &fallback)
                    };
                    if current_is_fallback {
                        store.set(Arc::new(local));
                    }
                }
                Ok(Err(failure)) => {
                    let current_is_fallback = {
                        let current = store.read();
                        Arc::ptr_eq(&*current, &fallback)
                    };
                    if !current_is_fallback {
                        return;
                    }
                    let message = format!(
                        "Local storage is unavailable: {failure}. Offline changes cannot be kept on this computer."
                    );
                    // The window will still render, so the only lasting evidence
                    // that this machine is running without the offline queue is
                    // the log.
                    tracing::error!(error = %failure, "the local sync store could not be opened");
                    error.set(Some(message.clone()));
                    storage_error.set(Some(message));
                }
                Err(_) => {
                    // The blocking task panicked; the in-memory fallback keeps
                    // sign-in usable and the panic is already logged.
                }
            }
        }
    });
    let mut active_user_id = use_signal(|| None::<i64>);
    // The client's token store is async, so "signed in" is its own signal: it flips
    // on a successful sign-in or restore and back on sign-out, and the render reads
    // it instead of asking the client every frame.
    let mut signed_in = use_signal(|| false);
    let mut display_name = use_signal(String::new);
    let mut role = use_signal(String::new);
    // Bumped after every sign-in so the project gate is drawn from a clean slate;
    // a stale selection from the previous session must not survive into this one.
    let mut picked = use_signal(|| None::<i64>);
    let mut auth_generation = use_signal(|| 0u64);
    let mut server_offline = use_signal(|| false);
    // Authentication errors stay beside the sign-in or project gate. Once inside
    // the shell, notices and business failures share one bottom-right popup.
    // One queue owns both kinds so success and failure follow the same lifetime.
    let mut toast = use_signal(Vec::<ToastMessage>::new);
    let (unauthorized_tx, unauthorized_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
    let (sync_tx, sync_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    // One channel for every window (see window::event_sender): a write in one
    // tells the others to re-read, and signing out tells the secondary windows
    // to close. A window ignores its own events - its screen already reloaded
    // after the write.

    let expire_session = Arc::new({
        let unauthorized_tx = unauthorized_tx.clone();
        move |generation| {
            let _ = unauthorized_tx.send(generation);
        }
    });
    let expire_for_login = expire_session.clone();

    let mut unauthorized_rx = Some(unauthorized_rx);
    let mut sync_rx = Some(sync_rx);
    use_future(move || {
        let unauthorized_rx = unauthorized_rx.take();
        let sync_rx = sync_rx.take();
        async move {
            let mut unauthorized_rx =
                unauthorized_rx.expect("the UI owns the unauthorized receiver");
            let mut sync_rx = sync_rx.expect("the UI owns the sync trigger");
            // Wake every 20 seconds even when no screen produces a new write, so
            // restoring the app offline does not leave a queue pending until the
            // person finds the Waiting screen.
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(20));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    generation = unauthorized_rx.recv() => {
                        let Some(generation) = generation else { break };
                        if auth_generation() != generation {
                            continue;
                        }
                        let client = api.read().clone();
                        let local = store.read().clone();
                        let _ = client.clear_session().await;
                        let _ = local.clear().await;
                        let _ = clear_session();
                        if auth_generation() != generation {
                            continue;
                        }
                        project.set(None);
                        projects.set(Vec::new());
                        picked.set(None);
                        pending_count.set(0);
                        blocked_count.set(0);
                        active_user_id.set(None);
                        signing_in.set(false);
                        restoring.set(false);
                        signed_in.set(false);
                        server_offline.set(false);
                        toast.set(Vec::new());
                        error.set(Some("Your session expired. Sign in again.".to_string()));
                        // The secondary windows have no session of their own:
                        // they close rather than show somebody else's work.
                        let _ = window::event_sender().send(window::WindowEvent {
                            source: window::MAIN_WINDOW,
                            kind: window::WindowEventKind::CloseAll,
                        });
                        window::clear();
                    }
                    trigger = sync_rx.recv() => {
                        if trigger.is_none() { break }
                        if !signed_in() || project().is_none() {
                            continue;
                        }
                        let client = api.read().clone();
                        let up = client.server_is_up().await;
                        server_offline.set(!up);
                        if up {
                            let local = store.read().clone();
                        if let Err(failure) = client.drain_outbox(local.as_ref()).await
                            && !matches!(failure.status(), Some(401)) {
                                server_offline.set(failure.is_offline());
                            }
                            let rows = local.pending().await.unwrap_or_default();
                            let counts = pending_writes::QueueCounts::from_entries(&rows);
                            pending_count.set(counts.pending);
                            blocked_count.set(counts.blocked);
                        }
                    }
                    _ = interval.tick() => {
                        if !signed_in() || project().is_none() {
                            continue;
                        }
                        let client = api.read().clone();
                        let up = client.server_is_up().await;
                        server_offline.set(!up);
                        if up {
                            let local = store.read().clone();
                            if let Err(failure) = client.drain_outbox(local.as_ref()).await
                                && !matches!(failure.status(), Some(401)) {
                                    server_offline.set(failure.is_offline());
                                }
                            let rows = local.pending().await.unwrap_or_default();
                            let counts = pending_writes::QueueCounts::from_entries(&rows);
                            pending_count.set(counts.pending);
                            blocked_count.set(counts.blocked);
                        }
                    }
                }
            }
        }
    });

    // A write in another window re-mounts the screen below (see `tick`): every
    // screen owns its loaders behind its own hooks, so a fresh instance is the
    // one reload that needs no new prop on twelve components.
    let mut tick = use_signal(|| 0u32);
    let mut event_rx = Some(window::event_sender().subscribe());
    use_future(move || {
        let mut event_rx = event_rx.take();
        async move {
            let Some(receiver) = event_rx.as_mut() else {
                return;
            };
            loop {
                match receiver.recv().await {
                    Ok(event)
                        if event.source != window::MAIN_WINDOW
                            && event.kind == window::WindowEventKind::Data =>
                    {
                        tick += 1
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    let login: EventHandler<()> = EventHandler::new(move |_| {
        if storage_error.read().is_some() || signing_in() {
            return;
        }
        signing_in.set(true);
        let generation = auth_generation() + 1;
        auth_generation.set(generation);
        error.set(None);
        let client = api.read().clone();
        let observer_client = client.clone();
        let user = username();
        let pass = password();
        let base_url = api_base_url();
        let observer_base_url = base_url.clone();
        let observer = Arc::new(move |tokens| {
            let _ = save_session(&StoredSession {
                base_url: observer_base_url.clone(),
                tokens,
            });
        });
        let expire = expire_for_login.clone();
        spawn(async move {
            observer_client.on_session(observer).await;
            observer_client
                .on_unauthorized(Arc::new({
                    let expire = expire.clone();
                    move || expire(generation)
                }))
                .await;
            match observer_client
                .sign_in(&wms_contract::SignInRequest {
                    username: user.clone(),
                    password: pass,
                    device_label: Some("Rust desktop".into()),
                })
                .await
            {
                Ok(tokens) => {
                    // A second sign-in may have started while this request was in
                    // flight. Its response must not replace the newer session.
                    if auth_generation() != generation {
                        return;
                    }
                    let local = match SqliteStore::open_user(tokens.user_id) {
                        Ok(local) => Arc::new(local),
                        Err(failure) => {
                            let message = format!("Local storage is unavailable: {failure}");
                            let _ = observer_client.clear_session().await;
                            let _ = clear_session();
                            error.set(Some(message));
                            signing_in.set(false);
                            signed_in.set(false);
                            return;
                        }
                    };
                    active_user_id.set(Some(tokens.user_id));
                    store.set(local);
                    storage_error.set(None);
                    display_name.set(tokens.display_name.clone());
                    role.set(format!("{:?}", tokens.role));
                    signed_in.set(true);
                    if let Err(e) = save_session(&StoredSession {
                        base_url: base_url.clone(),
                        tokens: tokens.clone(),
                    }) {
                        error.set(Some(e));
                    }
                    match observer_client.projects().await {
                        Ok(available) => {
                            if auth_generation() != generation {
                                return;
                            }
                            projects.set(available);
                            error.set(None);
                            // No auto-selection, even for an account with exactly one
                            // project: the gate exists so nobody starts work in the
                            // wrong job, and a single choice is still a choice.
                            picked.set(None);
                        }
                        Err(e) => {
                            if auth_generation() != generation {
                                return;
                            }
                            if matches!(e.status(), Some(401)) {
                                expire(generation);
                            } else {
                                error.set(Some(e.to_string()));
                            }
                        }
                    }
                    signing_in.set(false);
                    if auth_generation() != generation {
                        return;
                    }
                    refresh_counts(store.read().clone(), pending_count, blocked_count).await;
                }
                Err(e) => {
                    if auth_generation() != generation {
                        return;
                    }
                    signing_in.set(false);
                    error.set(Some(e.to_string()));
                }
            }
        });
    });

    use_effect(move || {
        // Credential Manager (CredReadW) and SQLite (create_dir_all, PRAGMA,
        // ALTER TABLE) are blocking Win32/file calls. Running them inside the
        // render effect froze the first frame — seconds of white window on a
        // roaming profile or while the antivirus scans %LOCALAPPDATA%. Read the
        // session and open the local store on the blocking pool, then run the
        // same restore logic on the async task.
        let opened = tokio::task::spawn_blocking(load_session);
        // The effect callback is FnMut and runs again on remount; clone the Arc
        // so the spawned task owns one reference instead of moving the captured
        // variable out of the closure.
        let expire_session = expire_session.clone();
        spawn(async move {
            let Ok(Ok(Some(stored))) = opened.await else {
                return;
            };
            if storage_error.read().is_some() {
                let _ = clear_session();
                return;
            }
            let client = match WmsApi::new(&stored.base_url) {
                Ok(client) => client,
                Err(failure) => {
                    error.set(Some(format!("Server address is invalid: {failure}")));
                    let _ = clear_session();
                    return;
                }
            };
            let restore_client = client.clone();
            let observer_base = stored.base_url.clone();
            let observer = Arc::new(move |tokens| {
                let _ = save_session(&StoredSession {
                    base_url: observer_base.clone(),
                    tokens,
                });
            });
            let user_id = stored.tokens.user_id;
            let opened_local = tokio::task::spawn_blocking(move || SqliteStore::open_user(user_id));
            let local = match opened_local.await {
                Ok(Ok(local)) => Arc::new(local),
                Ok(Err(failure)) => {
                    error.set(Some(format!("Local storage is unavailable: {failure}")));
                    let _ = clear_session();
                    return;
                }
                Err(_) => {
                    error.set(Some("Local storage is unavailable.".to_string()));
                    let _ = clear_session();
                    return;
                }
            };
            store.set(local);
            active_user_id.set(Some(stored.tokens.user_id));
            display_name.set(stored.tokens.display_name.clone());
            role.set(format!("{:?}", stored.tokens.role));
            api.set(Arc::new(client));
            // Do not paint the gate as if the stored refresh token had already
            // proved itself. Projects are loaded only after the API accepts it.
            restoring.set(true);
            let tokens = stored.tokens.clone();
            let generation = auth_generation();
            let expire = expire_session.clone();
            spawn(async move {
                restore_client.on_session(observer).await;
                restore_client
                    .on_unauthorized(Arc::new({
                        let expire = expire.clone();
                        move || expire(generation)
                    }))
                    .await;
                restore_client.restore_session(&tokens).await;
                match restore_client.projects().await {
                    Ok(available) => {
                        if auth_generation() != generation {
                            return;
                        }
                        projects.set(available);
                        picked.set(None);
                        signed_in.set(true);
                    }
                    Err(failure) => {
                        if matches!(failure.status(), Some(401)) {
                            expire(generation);
                        } else {
                            if auth_generation() != generation {
                                return;
                            }
                            let _ = restore_client.clear_session().await;
                            if !failure.is_offline() {
                                error.set(Some(failure.to_string()));
                            } else {
                                // A transport failure does not disprove the token.
                                // Keep it encrypted for the next launch, but require a
                                // fresh sign-in rather than showing an unverified gate.
                                error.set(Some(
                                    "The server is unavailable. Reconnect and sign in again."
                                        .to_string(),
                                ));
                            }
                            project.set(None);
                            projects.set(Vec::new());
                            picked.set(None);
                            pending_count.set(0);
                            blocked_count.set(0);
                            active_user_id.set(None);
                            signed_in.set(false);
                        }
                    }
                }
                if auth_generation() != generation {
                    return;
                }
                restoring.set(false);
                refresh_counts(store.read().clone(), pending_count, blocked_count).await;
            });
        });
    });

    let sign_out: EventHandler<()> = EventHandler::new(move |_| {
        // Invalidate the old callbacks before clearing credentials so a late
        // refresh response cannot paint the previous user's gate again.
        auth_generation.set(auth_generation() + 1);
        let client = api.read().clone();
        let local = store.read().clone();
        spawn(async move {
            // The local cache and queue belong to the person who is leaving. Clear
            // them FIRST: waiting for a logout round trip (up to the HTTP timeout)
            // used to leave the previous user's project data on disk while the
            // sign-in screen was already accepting the next person, and closing
            // the window in that window left the queue behind for good.
            let _ = local.clear().await;
            // The server call is a courtesy (revoke the session row); it must not
            // hold the local wipe hostage when the network is black-holed.
            let _ = tokio::time::timeout(Duration::from_secs(3), client.logout()).await;
        });
        let _ = clear_session();
        // Secondary windows belong to the session that just ended.
        let _ = window::event_sender().send(window::WindowEvent {
            source: window::MAIN_WINDOW,
            kind: window::WindowEventKind::CloseAll,
        });
        window::clear();
        // A shared workshop machine: the next person must not find the previous
        // password still in the form (a single Enter would sign them back in).
        let mut username = username;
        let mut password = password;
        username.set(String::new());
        password.set(String::new());
        project.set(None);
        projects.set(Vec::new());
        picked.set(None);
        pending_count.set(0);
        blocked_count.set(0);
        active_user_id.set(None);
        signing_in.set(false);
        restoring.set(false);
        signed_in.set(false);
        server_offline.set(false);
        toast.set(Vec::new());
        error.set(None);
    });

    use_effect(move || {
        let messages = toast();
        let delay = messages
            .iter()
            .map(|message| message.expires_at.saturating_duration_since(Instant::now()))
            .min();
        let Some(delay) = delay else { return };
        let mut toast = toast;
        spawn(async move {
            tokio::time::sleep(delay).await;
            // Every current message has its own immutable deadline. An older
            // wake-up cannot remove a newer one even when their text matches.
            let remaining: Vec<ToastMessage> = toast()
                .into_iter()
                .filter(|message| message.expires_at > Instant::now())
                .collect();
            toast.set(remaining);
        });
    });

    // Every save a screen reports also wakes the other windows: the notice is
    // the one place all of them already pass through.
    let notify: EventHandler<String> = EventHandler::new(move |message| {
        push_toast(toast, message, false);
        let _ = window::event_sender().send(window::WindowEvent {
            source: window::MAIN_WINDOW,
            kind: window::WindowEventKind::Data,
        });
    });
    let notify_error: EventHandler<String> = EventHandler::new(move |message| {
        error.set(None);
        push_toast(toast, message, true);
    });
    let dismiss_toast: EventHandler<u64> = EventHandler::new(move |id| remove_toast(toast, id));

    let is_signed_in = signed_in();
    let project_list = projects.read().clone();
    let selected = project.read().clone();
    let pending_value = pending_count();
    let blocked_value = blocked_count();
    let name = display_name();
    let role_value = role();

    rsx! {
        // The native WebView2 context menu offers Cut/Copy/Paste in a form that
        // flattens a spreadsheet block into one line. Disable it everywhere and
        // let the grid own those operations with its own keyboard handlers.
        // display:contents keeps this wrapper out of every layout calculation.
        div {
            style: "display: contents",
            oncontextmenu: move |event| event.prevent_default(),
            if restoring() {
            div { class: "auth",
                div { class: "auth-card restoring-card", role: "status", "aria-live": "polite",
                    span { class: "spinner", "aria-hidden": "true" }
                    h1 { "Restoring your session" }
                    p { class: "auth-sub", "Checking the server and loading your projects." }
                }
            }
        } else if !is_signed_in {
            SignIn {
                username,
                password,
                error,
                disabled: storage_error().is_some() || signing_in(),
                busy: signing_in(),
                on_submit: move |_| login.call(()),
            }
        } else if selected.is_none() {
            ProjectGate {
                projects: project_list,
                picked,
                error,
                on_enter: move |chosen: wms_contract::ProjectSummary| {
                    project.set(Some(chosen.clone()));
                    route.set(Route::Dashboard);
                    let _ = sync_tx.send(());
                    // The services a new window needs are published only once a
                    // project is open: a secondary window is a view of THIS
                    // project, never a second login.
                    window::install(window::AppServices {
                        api: api.read().clone(),
                        store: store.read().clone(),
                        project: chosen,
                        user_id: active_user_id().unwrap_or_default(),
                    });
                },
                on_sign_out: move |_| sign_out.call(()),
            }
        } else if let Some(chosen) = selected {
            Shell {
                route: route(),
                pending_count: pending_value,
                blocked_count: blocked_value,
                offline: server_offline(),
                user_name: name.clone(),
                user_role: role_value.clone(),
                project_code: chosen.code.clone(),
                project_name: chosen.name.clone(),
                on_navigate: move |next| route.set(next),
                on_sign_out: move |_| sign_out.call(()),
                on_open_window: move |next: Route| window::open_window(next),

                // A one-item keyed list, not a keyed element: Dioxus matches
                // keys between list items, and a changed key is what makes it
                // build the screen again (and reload) instead of patching it.
                for generation in [tick()] {
                    div { key: "{route():?}-{generation}", style: "display: contents",
                        {screen(route(), ScreenProps {
                            project_code: chosen.code.clone(),
                            api,
                            store,
                            user_id: active_user_id().unwrap_or_default(),
                            on_error: notify_error,
                            on_notice: notify,
                            on_route: EventHandler::new(move |next: Route| route.set(next)),
                            on_pending: EventHandler::new(move |count: usize| pending_count.set(count)),
                            on_blocked: EventHandler::new(move |count: usize| blocked_count.set(count)),
                            on_open_evidence: EventHandler::new(move |_| route.set(Route::Quality)),
                            on_open_ndt: EventHandler::new(move |_| route.set(Route::NdtRequests)),
                            on_pop_out: Some(EventHandler::new(move |_| window::open_window(route()))),
                        })}
                    }
                }

                if !toast().is_empty() {
                    div { class: "toast-stack", "aria-live": "off",
                        for message in toast().into_iter().take(3) {
                            // The shared component carries the markup; the app
                            // still owns the queue and the deadlines, so the
                            // immutable `expires_at` stays a desktop concern.
                            ui::Toast {
                                key: "{message.id}",
                                item: ui::ToastItem {
                                    id: message.id,
                                    message: message.message,
                                    is_error: message.is_error,
                                },
                                on_dismiss: dismiss_toast,
                            }
                        }
                    }
                }
            }
        }
        }
    }
}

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

const TOAST_LIFETIME: Duration = Duration::from_secs(10);

/// One transient message. Each immutable deadline lets one effect expire the
/// whole queue without an older timer dismissing a newer message. Authentication
/// failures stay inline instead.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToastMessage {
    id: u64,
    message: String,
    is_error: bool,
    expires_at: Instant,
}

impl ToastMessage {
    fn new(message: String, is_error: bool) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            message,
            is_error,
            expires_at: Instant::now() + TOAST_LIFETIME,
        }
    }
}

fn push_toast(mut toast: Signal<Vec<ToastMessage>>, message: String, is_error: bool) {
    let mut pending = toast();
    pending.retain(|current| current.message != message || current.is_error != is_error);
    pending.push(ToastMessage::new(message, is_error));
    // Three visible messages are enough to report rapid failures without turning
    // the register into a notification log. Newest messages remain visible.
    if pending.len() > 3 {
        pending.drain(..pending.len() - 3);
    }
    toast.set(pending);
}

fn remove_toast(mut toast: Signal<Vec<ToastMessage>>, id: u64) {
    toast.set(
        toast()
            .into_iter()
            .filter(|message| message.id != id)
            .collect(),
    );
}

/// The sign-in screen. A form standing alone in the window is the one place the
/// app may use a size larger than every other form.
#[component]
fn SignIn(
    username: Signal<String>,
    password: Signal<String>,
    error: Signal<Option<String>>,
    #[props(default = false)] disabled: bool,
    #[props(default = false)] busy: bool,
    #[props(!default)] on_submit: EventHandler<()>,
) -> Element {
    let mut user = username;
    let mut pass = password;

    rsx! {
        div { class: "auth",
            div { class: "auth-card",
                div { class: "auth-brand",
                    span { class: "logo", "W" }
                    span { class: "brand", "WMS" }
                }
                h1 { "Sign in" }
                p { class: "auth-sub", "Welding management for this computer's account." }

                if let Some(message) = error() {
                    div { class: "error", role: "alert", "{message}" }
                }

                form {
                    class: "auth-form",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if !disabled && !busy {
                            on_submit.call(());
                        }
                    },
                    div { class: "field",
                        label { r#for: "signin-user", "Username" }
                        input {
                            id: "signin-user",
                            class: "inp",
                            autocomplete: "username",
                            value: "{user}",
                            disabled,
                            autofocus: true,
                            oninput: move |event| user.set(event.value()),
                        }
                    }
                    div { class: "field",
                        label { r#for: "signin-pass", "Password" }
                        input {
                            id: "signin-pass",
                            class: "inp",
                            r#type: "password",
                            autocomplete: "current-password",
                            value: "{pass}",
                            disabled,
                            oninput: move |event| pass.set(event.value()),
                        }
                    }
                    button {
                        class: "btn primary block",
                        r#type: "submit",
                        style: "margin-top: 4px",
                        "aria-busy": if busy { "true" } else { "false" },
                        disabled,
                        if busy { "Signing in…" } else { "Sign in" }
                    }
                }
            }
        }
    }
}

/// The entry gate. Signed in with no project chosen, the shell does not render at
/// all: a register without its project in view is a register about nothing.
///
/// <para>A row only MARKS the choice; the "Enter project" button commits it. That
/// is deliberate — a misclick on a list must not start work in the wrong job —
/// and it keeps the gate readable at a glance instead of flashing the shell.</para>
#[component]
fn ProjectGate(
    projects: Vec<wms_contract::ProjectSummary>,
    picked: Signal<Option<i64>>,
    error: Signal<Option<String>>,
    #[props(!default)] on_enter: EventHandler<wms_contract::ProjectSummary>,
    #[props(!default)] on_sign_out: EventHandler<MouseEvent>,
) -> Element {
    let mut choice = picked;
    let selected_row = projects
        .iter()
        .find(|row| Some(row.id) == choice())
        .cloned();

    rsx! {
        div { class: "gate",
            div { class: "gate-card",
                header {
                    h1 { "Choose a project" }
                    p { class: "page-sub",
                        "The dashboard, the registers and the production pipeline all belong to one "
                        "project. Sign out to change it later."
                    }
                }

                if let Some(message) = error() {
                    div { class: "banner blocked", style: "margin: 12px 20px 0", role: "alert",
                        span { "{message}" }
                    }
                }

                if projects.is_empty() {
                    ui::EmptyState {
                        title: "No project is open to this account".to_string(),
                        detail: Some(
                            "An administrator adds members to projects. Nobody has added this account yet.".to_string()
                        ),
                    }
                } else {
                    div { class: "gate-list",
                        for row in projects {
                            button {
                                key: "{row.id}",
                                class: "gate-row",
                                "aria-selected": if Some(row.id) == choice() { "true" } else { "false" },
                                onclick: {
                                    let id = row.id;
                                    move |_| choice.set(Some(id))
                                },
                                div { class: "gate-row-main",
                                    div { class: "gate-code", "{row.code}" }
                                    div { class: "gate-name", "{row.name}" }
                                    div { class: "gate-meta", "{row.client} · {row.location}" }
                                }
                                if Some(row.id) == choice() {
                                    ui::Icon { name: "chevron-right".to_string() }
                                }
                            }
                        }
                    }
                }

                footer {
                    button { class: "btn ghost", onclick: move |event| on_sign_out.call(event), "Sign out" }
                    button {
                        class: "btn primary",
                        disabled: selected_row.is_none(),
                        onclick: move |_| {
                            if let Some(some) = selected_row.clone() {
                                on_enter.call(some);
                            }
                        },
                        "Enter project"
                    }
                }
            }
        }
    }
}

/// Reads the local queue so the sidebar's badge is honest on the very first frame,
/// before anything has been sent. Both counters live together because a blocked
/// write is a different problem from a waiting one and the sidebar paints them
/// differently.
pub async fn refresh_counts(
    local: Arc<SqliteStore>,
    mut pending: Signal<usize>,
    mut blocked: Signal<usize>,
) {
    match local.pending().await {
        Ok(entries) => {
            let counts = pending_writes::QueueCounts::from_entries(&entries);
            pending.set(counts.pending);
            blocked.set(counts.blocked);
        }
        Err(_) => {
            // A store that cannot be read shows an empty queue rather than a stale
            // one: claiming "nothing is waiting" is recoverable, showing entries
            // that are no longer there is not.
            pending.set(0);
            blocked.set(0);
        }
    }
}

/// The stage label a person reads. The domain's names are PascalCase identifiers
/// ("FitUp"), which is not what anybody writes on a weld map.
pub fn stage_label(stage: wms_contract::JointStage) -> &'static str {
    match stage {
        wms_contract::JointStage::Cutting => "Cutting",
        wms_contract::JointStage::Dimension => "Dim before welding",
        wms_contract::JointStage::FitUp => "Fit up",
        wms_contract::JointStage::Welding => "Welding",
        wms_contract::JointStage::Visual => "Visual",
        wms_contract::JointStage::NDT => "NDT",
        wms_contract::JointStage::DimensionAfterWelding => "Dim after welding",
    }
}

fn main() {
    // First, before anything can fail: a release build has no console, so a
    // panic during startup would otherwise be a window that never appears with
    // no record anywhere. The hook is installed even when the log file cannot be
    // opened, and `tracing` events follow the same sink afterwards.
    let log_path = logging::install();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        log = log_path.as_deref().map(|path| path.display().to_string()),
        "WMS desktop starting"
    );
    if let Some(path) = &log_path {
        // `writeln!` and not `println!`: a windows-subsystem process has no
        // console, and `println!` PANICS when stdout is invalid — a startup crash
        // caused by the very line meant to report where the log is. Writing to
        // the handle and ignoring the error is the whole point.
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "WMS desktop log: {}", path.display());
    }

    dioxus::LaunchBuilder::desktop()
        .with_cfg(desktop_config("WMS".to_string(), true))
        .launch(App);
}

/// The stylesheet every window loads: tokens first, then this client's sheet.
///
/// <para>Head components created through JavaScript can race the first paint in
/// WebView2. Loading the same embedded CSS before the app mounts cannot race,
/// and there is no stylesheet file to forget beside the executable.</para>
fn head_css() -> String {
    format!("<style>{}\n{APP_CSS}</style>", wms_ui::TOKENS_CSS)
}

/// The devtools port for the CDP-based UI checks, when the operator asks for it.
fn devtools_args() -> String {
    std::env::var("WMS_DEVTOOLS_PORT")
        .ok()
        .map(|port| format!("--remote-debugging-port={port}"))
        .unwrap_or_default()
}

/// The window configuration the main window launches with.
fn desktop_config(title: String, maximized: bool) -> dioxus::desktop::Config {
    dioxus::desktop::Config::new()
        .with_custom_head(head_css())
        // No native menu bar: the Window/Edit/Help strip is Dioxus's default,
        // and nothing in it is this app's (the grid has its own keyboard
        // handling for copy/paste).
        .with_menu(None)
        .with_windows_browser_args(devtools_args())
        .with_window(
            dioxus::desktop::WindowBuilder::new()
                .with_title(title)
                // Open maximized, not borderless: the workshop still needs the
                // native close/minimize/restore buttons.
                .with_maximized(maximized)
                .with_min_inner_size(dioxus::desktop::LogicalSize::new(360.0, 480.0)),
        )
}

/// A popped-out screen: its own window, titled with what it shows and sized so
/// two of them fit side by side on a 1920-wide desk.
pub(crate) fn secondary_config(route: Route) -> dioxus::desktop::Config {
    dioxus::desktop::Config::new()
        .with_custom_head(head_css())
        .with_menu(None)
        .with_windows_browser_args(devtools_args())
        .with_window(
            dioxus::desktop::WindowBuilder::new()
                .with_title(format!("WMS · {}", route.label()))
                .with_inner_size(dioxus::desktop::LogicalSize::new(960.0, 900.0))
                .with_min_inner_size(dioxus::desktop::LogicalSize::new(360.0, 480.0)),
        )
}
