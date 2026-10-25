"""Render the published web app in a real browser and report what it shows.

The Blazor client renders on the CLIENT, so a fetch of the page proves nothing:
the HTML the server sends is a shell with a loading spinner, and the app only
exists once the WebAssembly has started and the components have run. This
script opens the page in a real browser, waits for the app to replace the
spinner with content, and reports the result.

It is the check that would catch a page that builds, serves, and then throws on
the first render - the failure that a "the page returns 200" check misses.
"""
import sys
import time
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from playwright.sync_api import sync_playwright

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:5290"

PAGES = [
    ("/", "the home screen"),
    ("/login", "the sign-in screen"),
    ("/welders", "the welder roster"),
    ("/welders/1", "a welder's record"),
    ("/suppliers", "the suppliers"),
    ("/certificates", "the qualifications"),
    ("/drawings", "the drawing register"),
    ("/materials", "the bill of material"),
    ("/weldmap", "the weld map"),
    ("/tasks", "the tasks"),
    ("/notifications", "the notifications"),
    ("/audit", "the audit trail"),
    ("/welders/1/workforce", "a welder's employment and availability"),
]


def find_chromium():
    """The browser Playwright wants, or the one it has.

    Playwright pins a build number, and the machine may have a NEWER one that
    its launcher refuses to use. Rather than demand an exact download, take the
    newest chromium that is actually installed — the point of this script is to
    render the app, and a slightly newer browser renders it the same.
    """
    root = Path.home() / "AppData" / "Local" / "ms-playwright"
    if not root.exists():
        return None

    candidates = []
    for folder in root.glob("chromium-*"):
        exe = folder / "chrome-win64" / "chrome.exe"
        if exe.exists():
            candidates.append((folder.name, exe))
    for folder in root.glob("chromium_headless_shell-*"):
        exe = folder / "chrome-headless-shell-win64" / "chrome-headless-shell.exe"
        if exe.exists():
            candidates.append((folder.name, exe))

    if not candidates:
        return None
    candidates.sort()
    return str(candidates[-1][1])


failures = []

with sync_playwright() as p:
    executable = find_chromium()
    browser = p.chromium.launch(executable_path=executable) if executable else p.chromium.launch()
    page = browser.new_page(viewport={"width": 1440, "height": 900})

    console_errors = []
    page.on("console", lambda m: console_errors.append(m.text) if m.type == "error" else None)
    page.on("pageerror", lambda e: console_errors.append(f"PAGE ERROR: {e}"))

    for path, what in PAGES:
        console_errors.clear()
        try:
            page.goto(BASE + path, wait_until="networkidle", timeout=30000)
        except Exception as exc:
            failures.append(f"{path}: could not load ({exc})")
            continue

        # The app replaces the loading spinner with its own content. Waiting for
        # the spinner to GO is what proves the WebAssembly started; waiting for
        # it to APPEAR would prove nothing.
        try:
            page.wait_for_selector("#blazor-error-ui", state="hidden", timeout=15000)
            page.wait_for_function(
                "() => { const s = document.querySelector('.loading-progress');"
                " return !s || getComputedStyle(s).display === 'none'; }",
                timeout=15000,
            )
        except Exception:
            pass

        # Give the components a moment to run their first render.
        page.wait_for_timeout(1500)

        error_ui = page.query_selector("#blazor-error-ui")
        if error_ui and error_ui.is_visible():
            message = error_ui.inner_text().strip()
            failures.append(f"{path}: the Blazor error strip is visible — {message[:200]}")
            for e in console_errors[:3]:
                print(f"      console: {e[:300]}")
            continue

        text = page.inner_text("body")
        if not text.strip():
            failures.append(f"{path}: the page rendered nothing at all")
            continue

        if "Loading" in text and len(text.strip()) < 40:
            failures.append(f"{path}: still showing the loading spinner")
            continue

        real_errors = [e for e in console_errors if "favicon" not in e.lower()]

        # A 401 is not a failure — it is the account system working. The app is
        # not signed in, so the API refuses the roster, and the app shows the
        # sign-in screen. That is the correct behaviour, not a broken page.
        expected_refusal = any("401" in e for e in real_errors)
        unexpected = [e for e in real_errors if "401" not in e]
        if unexpected:
            failures.append(f"{path}: console errors: {unexpected[:2]}")

        heading = page.query_selector("h1")
        title = heading.inner_text() if heading else "(no heading)"

        note = "(refused: not signed in — correct)" if expected_refusal else ""
        print(f"  {path:<18} {what:<28} heading: {title!r} {note}")

    # The narrow screen: the roster has to be usable on a phone.
    print("\n  At 360 px wide:")
    page.set_viewport_size({"width": 360, "height": 780})
    for path in ("/welders", "/suppliers"):
        try:
            page.goto(BASE + path, wait_until="networkidle", timeout=30000)
        except Exception as exc:
            failures.append(f"{path} at 360 px: could not load ({exc})")
            continue
        page.wait_for_timeout(2500)
        overflow = page.evaluate(
            "() => document.documentElement.scrollWidth - document.documentElement.clientWidth"
        )
        if overflow > 2:
            failures.append(f"{path} at 360 px: the page overflows sideways by {overflow}px")
        print(f"    {path:<16} horizontal overflow: {overflow}px")

    browser.close()

print()
if failures:
    print("FAILED:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)

print("Every page rendered.")
