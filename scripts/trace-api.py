"""Trace the API calls a page makes, with the reason any of them failed.

The browser refuses a cross-origin call for reasons it does not explain in the
console, and "ERR_FAILED" is the whole message. This prints the request, the
response, and the CORS headers, so the refusal can be read rather than guessed
at.
"""
import pathlib
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from playwright.sync_api import sync_playwright

URL = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:5290/welders"

root = pathlib.Path.home() / "AppData" / "Local" / "ms-playwright"
cands = sorted(root.glob("chromium-*"))
exe = cands[-1] / "chrome-win64" / "chrome.exe"

with sync_playwright() as p:
    browser = p.chromium.launch(executable_path=str(exe))
    page = browser.new_page()

    def on_request(request):
        if "/api/" in request.url:
            print(f"  REQ  {request.method} {request.url}")
            print(f"       origin header: {request.headers.get('origin')}")

    def on_failed(request):
        if "/api/" in request.url:
            print(f"  FAIL {request.url}")
            print(f"       {request.failure}")

    def on_response(response):
        if "/api/" in response.url:
            allow = response.headers.get("access-control-allow-origin")
            print(f"  RESP {response.status} {response.url}")
            print(f"       allow-origin: {allow}")

    page.on("request", on_request)
    page.on("requestfailed", on_failed)
    page.on("response", on_response)

    print(f"Opening {URL}")
    page.goto(URL, wait_until="networkidle", timeout=30000)
    page.wait_for_timeout(4000)
    browser.close()
