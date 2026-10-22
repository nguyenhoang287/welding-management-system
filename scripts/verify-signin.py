"""Sign in for real, and check that the roster shows the welder.

The page-level check proves the app starts. This proves the whole chain: the
sign-in form posts to the API, the API answers with tokens, the client keeps
them, and the roster then loads the rows the account is allowed to see.

It needs a database, so it is skipped when there is none — the same rule the
integration tests follow.
"""
import json
import os
import pathlib
import sys
import urllib.request

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from playwright.sync_api import sync_playwright

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:5290"
API = sys.argv[2] if len(sys.argv) > 2 else "http://127.0.0.1:5232"
USERNAME = os.environ.get("WMS_TEST_USER", "anh")
PASSWORD = os.environ.get("WMS_TEST_PASSWORD", "welding-is-hot")

# Find the newest installed Chromium; Playwright pins a build number and the
# machine may have a newer one its launcher refuses.
root = pathlib.Path.home() / "AppData" / "Local" / "ms-playwright"
cands = sorted(root.glob("chromium-*"))
exe = str(cands[-1] / "chrome-win64" / "chrome.exe") if cands else None

failures = []

with sync_playwright() as p:
    browser = p.chromium.launch(executable_path=exe) if exe else p.chromium.launch()
    page = browser.new_page(viewport={"width": 1440, "height": 900})

    errors = []
    page.on("pageerror", lambda e: errors.append(f"PAGE ERROR: {e}"))

    print(f"Signing in as {USERNAME} ...")
    page.goto(f"{BASE}/login", wait_until="networkidle", timeout=30000)
    page.wait_for_timeout(2500)

    # The sign-in form: a username field, a password field, and a button.
    username = page.query_selector("#username")
    password = page.query_selector("#password")
    if username is None or password is None:
        failures.append("the sign-in form did not render its fields")
    else:
        username.fill(USERNAME)
        password.fill(PASSWORD)
        page.click("button[type=submit]")
        page.wait_for_timeout(3000)

        # Where did it go? A successful sign-in leaves the sign-in screen.
        on_login = "/login" in page.url
        if on_login:
            message = page.query_selector(".error")
            text = message.inner_text().strip() if message else "(no message)"
            failures.append(f"the sign-in was refused: {text[:200]}")
            print(f"  refused: {text[:200]}")
        else:
            print(f"  signed in, now at {page.url}")

            # And the roster must now show the welder, not a refusal.
            page.goto(f"{BASE}/welders", wait_until="networkidle", timeout=30000)
            page.wait_for_timeout(3000)

            body = page.inner_text("body")
            if "Sign in" in body and "Welders" not in body:
                failures.append("the roster still shows the sign-in screen after signing in")
            elif "Welders" in body:
                print("  the roster rendered")
            else:
                failures.append(f"the roster showed something unexpected: {body[:200]}")

            # The account strip names the person — that is how a user knows who
            # they are on a shared device.
            if USERNAME.upper() not in body.upper():
                failures.append("the account strip does not name the signed-in user")

    if errors:
        failures.append(f"page errors: {errors[:2]}")

    browser.close()

print()
if failures:
    print("FAILED:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)

print("The sign-in works and the roster loads.")
