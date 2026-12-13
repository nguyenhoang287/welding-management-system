//! Keyboard focus for desktop data-entry dialogs.
use dioxus::prelude::*;

pub(crate) fn use_modal_focus(id: &'static str, fallback: &'static str) {
    use_effect(move || {
        spawn(async move {
            let id = serde_json::to_string(id).expect("dialog id");
            let fallback = serde_json::to_string(fallback).expect("dialog focus fallback");
            let script = format!(
                r#"
                const panel = document.getElementById({id});
                if (!panel) return;
                const opener = document.activeElement;
                const focusable = () => Array.from(panel.querySelectorAll(
                    'button:not([disabled]), [href], input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])'
                )).filter(el => el.tabIndex >= 0 && el.getClientRects().length);
                panel.focus({{preventScroll:true}});
                const keyboard = e => {{
                    if (e.key !== 'Tab') return;
                    const choices = focusable();
                    const focused = document.activeElement;
                    const current = focused?.closest('.sel-pop')?.parentElement?.querySelector('.sel-btn') || focused;
                    if (!choices.length) {{ e.preventDefault(); panel.focus(); return; }}
                    if (!choices.includes(current) || (e.shiftKey && current === choices[0])
                        || (!e.shiftKey && current === choices.at(-1))) {{
                        e.preventDefault();
                        (e.shiftKey ? choices.at(-1) : choices[0]).focus();
                    }}
                }};
                document.addEventListener('keydown', keyboard, true);
                const observer = new MutationObserver(() => {{
                    if (panel.isConnected) {{
                        if (document.activeElement === document.body) panel.focus({{preventScroll:true}});
                        return;
                    }}
                    observer.disconnect();
                    document.removeEventListener('keydown', keyboard, true);
                    const target = opener?.isConnected && opener !== document.body
                        ? opener : document.querySelector({fallback});
                    target?.focus({{preventScroll:true}});
                }});
                observer.observe(document.body, {{childList:true, subtree:true}});
            "#
            );
            let _ = dioxus::document::eval(&script).await;
        });
    });
}
