//! Window-local refresh policy. A background change is not permission to
//! discard work in progress.
use crate::ui::Route;
use dioxus::prelude::*;

#[derive(Clone, Copy)]
pub(crate) struct RemoteRevision(pub(crate) ReadSignal<u32>);

fn refreshes_in_place(route: Route) -> bool {
    matches!(
        route,
        Route::DataControl | Route::FitUpReport | Route::VisualReport | Route::WeldSummary
    )
}

#[component]
pub(crate) fn RefreshFrame(
    route: ReadSignal<Route>,
    revision: ReadSignal<u32>,
    children: Element,
) -> Element {
    use_context_provider(|| RemoteRevision(revision));
    let mut applied = use_signal(|| (route(), revision()));
    let mut remount = use_signal(|| 0u32);
    let mut confirming = use_signal(|| false);
    use_effect(move || {
        let now = (route(), revision());
        let old = *applied.peek();
        if old.0 != now.0 {
            applied.set(now);
            confirming.set(false);
        } else if old != now && now.0 == Route::Dashboard {
            applied.set(now);
            remount += 1;
        }
    });

    let current = (route(), revision());
    let previous = applied();
    let notify = current.0 == previous.0
        && current != previous
        && current.0 != Route::Dashboard
        && !refreshes_in_place(current.0);

    rsx! {
        if notify {
            div { class: "banner", role: "status",
                span { class: "dot", "aria-hidden": "true" }
                if confirming() {
                    span { "Reloading discards unsaved edits on this screen. Save them before reloading." }
                    button { class: "btn sm", onclick: move |_| confirming.set(false), "Keep editing" }
                    button { class: "btn ghost sm",
                        onclick: move |_| {
                            confirming.set(false);
                            applied.set((route(), revision()));
                            remount += 1;
                        },
                        "Reload now"
                    }
                } else {
                    span { "New data is available. Reload when you finish editing." }
                    button { class: "btn ghost sm", onclick: move |_| confirming.set(true), "Review reload" }
                }
            }
        }
        for generation in [remount()] {
            div { key: "{current.0:?}-{generation}", style: "display: contents", {children.clone()} }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    thread_local! {
        static REVISION: Cell<Option<Signal<u32>>> = const { Cell::new(None) };
        static DRAFT: RefCell<Option<Signal<String>>> = const { RefCell::new(None) };
        static MOUNTS: Cell<usize> = const { Cell::new(0) };
        static LAST_REVISION: Cell<u32> = const { Cell::new(0) };
    }

    #[component]
    fn DraftForm() -> Element {
        let draft = use_signal(String::new);
        use_hook(|| MOUNTS.with(|mounts| mounts.set(mounts.get() + 1)));
        DRAFT.with(|value| *value.borrow_mut() = Some(draft));
        let remote = use_context::<RemoteRevision>();
        let revision = (remote.0)();
        LAST_REVISION.with(|seen| seen.set(revision));
        rsx! { div { "{draft()} - revision {revision}" } }
    }

    fn production() -> Element {
        let route = use_signal(|| Route::Production);
        let revision = use_signal(|| 0u32);
        REVISION.with(|value| value.set(Some(revision)));
        rsx! { RefreshFrame { route, revision, DraftForm {} } }
    }

    #[test]
    fn a_background_notice_keeps_the_form_mounted_with_its_draft() {
        let mut dom = VirtualDom::new(production);
        dom.rebuild_to_vec();
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            let mut draft = DRAFT.with(|value| (*value.borrow()).unwrap());
            draft.set("measurement not yet saved".into());
            let mut revision = REVISION.with(|value| value.get().unwrap());
            revision.set(1);
        });
        dom.render_immediate_to_vec();
        assert_eq!(LAST_REVISION.with(Cell::get), 1);
        dom.in_runtime(|| {
            let draft = DRAFT.with(|value| (*value.borrow()).unwrap());
            assert_eq!(&*draft.peek(), "measurement not yet saved");
            assert_eq!(MOUNTS.with(Cell::get), 1);
        });
    }
}
