//! Root desktop application component, session lifecycle, and background sync.

mod auth;
mod routing;

use std::sync::Arc;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use wms_api::WmsApi;
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use crate::qa_profile::LaunchMode;
use crate::session::{SessionPersistence, StoredSession};
use crate::ui::{self, Route, Shell};
use crate::{DEFAULT_API, api_base_url, pending_writes, refresh_counts, window};

pub(crate) use routing::{ScreenProps, screen};

use auth::{ProjectGate, SignIn, ToastMessage, push_toast, remove_toast};

async fn pull_remote_changes(client: &WmsApi, store: &dyn SyncStore, code: &str) -> bool {
    let mut changed = false;
    for scope in [Some(code), None] {
        match client.poll_change_feed(store, scope).await {
            Ok(updated) => changed |= updated,
            Err(error) if error.status() != Some(401) => {
                tracing::debug!(scope, %error, "could not pull remote changes; leaving checkpoint intact");
            }
            Err(_) => break,
        }
    }
    changed
}

#[component]
pub(crate) fn App() -> Element {
    let LaunchMode(qa) = use_context::<LaunchMode>();
    let is_qa = qa.is_some();
    let persistence = if is_qa {
        SessionPersistence::Ephemeral
    } else {
        SessionPersistence::System
    };
    let username = use_signal(String::new);
    let password = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut projects = use_signal(Vec::<wms_contract::ProjectSummary>::new);
    let mut project = use_signal(|| None::<wms_contract::ProjectSummary>);
    let mut route = use_signal(|| Route::Dashboard);
    let mut review_sync = use_signal(|| false);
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
    let mut api = use_signal(|| {
        if let Some(qa) = &qa {
            // A QA startup failure must not construct the normal client.
            return Arc::new(
                qa.client()
                    .expect("could not construct the QA fixture client"),
            );
        }
        match WmsApi::new(&api_base_url()) {
            Ok(client) => Arc::new(client),
            Err(failure) => {
                let message = format!("Server address is invalid: {failure}");
                tracing::error!(error = %failure, url = %api_base_url(), "invalid server address");
                error.set(Some(message.clone()));
                storage_error.set(Some(message));
                Arc::new(WmsApi::new(DEFAULT_API).expect("the built-in server address is valid"))
            }
        }
    });
    let mut store = use_signal(|| fallback_store.clone());
    // Open the persistent queue off the render thread. A session restore may
    // install the signed-in user's store first, so only the still-fallback
    // signal is overwritten and only its failure is reported.
    use_future(move || {
        let fallback = fallback_store.clone();
        async move {
            if is_qa {
                return;
            }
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
    // Re-renders must keep the senders connected to the receivers in use_future.
    let (unauthorized_tx, sync_tx, receivers) = use_hook(|| {
        let (unauthorized_tx, unauthorized_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let (sync_tx, sync_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let receivers = Arc::new(std::sync::Mutex::new(Some((unauthorized_rx, sync_rx))));
        (unauthorized_tx, sync_tx, receivers)
    });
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

    use_future(move || {
        let receivers = receivers.lock().expect("sync receivers lock").take();
        async move {
            let Some((mut unauthorized_rx, mut sync_rx)) = receivers else {
                return;
            };
            let mut auth_channel_open = true;
            let mut sync_channel_open = true;
            // Wake every 20 seconds even when no screen produces a new write, so
            // restoring the app offline does not leave a queue pending until the
            // person finds the Waiting screen.
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(20));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    generation = unauthorized_rx.recv(), if auth_channel_open => {
                        let Some(generation) = generation else {
                            auth_channel_open = false;
                            continue;
                        };
                        if auth_generation() != generation {
                            continue;
                        }
                        let client = api.read().clone();
                        let local = store.read().clone();
                        let _ = client.clear_session().await;
                        let _ = local.clear().await;
                        let _ = persistence.clear();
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
                        continue;
                    }
                    trigger = sync_rx.recv(), if sync_channel_open => {
                        if trigger.is_none() {
                            sync_channel_open = false;
                            continue;
                        }
                    }
                    _ = interval.tick() => {}
                }

                let Some(chosen) = project().filter(|_| signed_in()) else {
                    continue;
                };
                let generation = auth_generation();
                let client = api.read().clone();
                let local = store.read().clone();
                let recovered = *server_offline.peek();
                let up = client.server_is_up().await;
                if auth_generation() != generation || !signed_in() {
                    continue;
                }
                server_offline.set(!up);
                if !up {
                    refresh_counts(local, pending_count, blocked_count).await;
                    continue;
                }
                let result = client.drain_outbox(local.as_ref()).await;
                if auth_generation() != generation || !signed_in() {
                    continue;
                }
                refresh_counts(local.clone(), pending_count, blocked_count).await;
                if let Err(failure) = result
                    && failure.is_offline()
                {
                    server_offline.set(true);
                    continue;
                }
                let changed = pull_remote_changes(&client, local.as_ref(), &chosen.code).await;
                if auth_generation() == generation
                    && signed_in()
                    && project().is_some_and(|p| p.id == chosen.id)
                    && (recovered || changed)
                {
                    let _ = window::event_sender().send(window::WindowEvent {
                        source: window::REMOTE_FOLLOWER,
                        kind: window::WindowEventKind::Data,
                    });
                }
            }
        }
    });

    // A write can reach SQLite while the server is down. Refresh the banner
    // from that account's local state without starting a remote sync poll.
    let refresh_local_queue = move || {
        if !signed_in() || project.peek().is_none() {
            return;
        }
        let generation = auth_generation();
        let local = store.read().clone();
        spawn(async move {
            if auth_generation() == generation && signed_in() {
                refresh_counts(local, pending_count, blocked_count).await;
            }
        });
    };

    // Window-local revision; each screen decides when it is safe to apply.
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
                        tick += 1;
                        if event.source != window::REMOTE_FOLLOWER {
                            refresh_local_queue();
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    let qa_for_login = qa.clone();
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
        let qa = qa_for_login.clone();
        let base_url = if is_qa {
            client.base_url()
        } else {
            api_base_url()
        };
        let observer_base_url = base_url.clone();
        let observer = Arc::new(move |tokens| {
            let _ = persistence.save(&StoredSession {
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
                    let opened = match &qa {
                        Some(profile) => profile.open_user(tokens.user_id),
                        None => SqliteStore::open_user(tokens.user_id),
                    };
                    let local = match opened {
                        Ok(local) => Arc::new(local),
                        Err(failure) => {
                            let message = format!("Local storage is unavailable: {failure}");
                            let _ = observer_client.clear_session().await;
                            let _ = persistence.clear();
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
                    if let Err(e) = persistence.save(&StoredSession {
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
        if is_qa {
            return;
        }
        // Credential Manager (CredReadW) and SQLite (create_dir_all, PRAGMA,
        // ALTER TABLE) are blocking Win32/file calls. Running them inside the
        // render effect froze the first frame — seconds of white window on a
        // roaming profile or while the antivirus scans %LOCALAPPDATA%. Read the
        // session and open the local store on the blocking pool, then run the
        // same restore logic on the async task.
        let opened = tokio::task::spawn_blocking(move || persistence.load());
        // The effect callback is FnMut and runs again on remount; clone the Arc
        // so the spawned task owns one reference instead of moving the captured
        // variable out of the closure.
        let expire_session = expire_session.clone();
        spawn(async move {
            let Ok(Ok(Some(stored))) = opened.await else {
                return;
            };
            if storage_error.read().is_some() {
                let _ = persistence.clear();
                return;
            }
            let client = match WmsApi::new(&stored.base_url) {
                Ok(client) => client,
                Err(failure) => {
                    error.set(Some(format!("Server address is invalid: {failure}")));
                    let _ = persistence.clear();
                    return;
                }
            };
            let restore_client = client.clone();
            let observer_base = stored.base_url.clone();
            let observer = Arc::new(move |tokens| {
                let _ = persistence.save(&StoredSession {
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
                    let _ = persistence.clear();
                    return;
                }
                Err(_) => {
                    error.set(Some("Local storage is unavailable.".to_string()));
                    let _ = persistence.clear();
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
        let _ = persistence.clear();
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

    use_context_provider(|| {
        window::ClipboardNotice(EventHandler::new(move |message: String| {
            push_toast(toast, message, false);
        }))
    });

    // Every save a screen reports also wakes the other windows: the notice is
    // the one place all of them already pass through.
    let notify: EventHandler<String> = EventHandler::new(move |message| {
        push_toast(toast, message, false);
        refresh_local_queue();
        let _ = window::event_sender().send(window::WindowEvent {
            source: window::MAIN_WINDOW,
            kind: window::WindowEventKind::Data,
        });
    });
    let notify_error: EventHandler<String> = EventHandler::new(move |message| {
        error.set(None);
        push_toast(toast, message, true);
        refresh_local_queue();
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
                    review_sync.set(false);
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
                on_review_sync: move |_| review_sync.set(true),

                window::RefreshFrame {
                    route,
                    revision: tick,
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
                            on_pop_out: Some(EventHandler::new(move |_| window::open_window(route(), qa.as_ref()))),
                        })}
                }

                if review_sync() {
                    pending_writes::PendingWrites {
                        key: "{auth_generation()}",
                        api,
                        store,
                        project_code: chosen.code.clone(),
                        on_close: move |_| review_sync.set(false),
                        on_changed: move |_| refresh_local_queue(),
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
