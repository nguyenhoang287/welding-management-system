# Isolated Desktop Release QA on one Windows host

Use a new synthetic WMS Server/PostgreSQL fixture, bound only to a known private IPv4 loopback port. Do not point the QA client at an installed WMS instance or enter real credentials. This procedure exercises two executable/WebView2/SQLite profiles on one host; it does not qualify as a clean workstation install or two-device acceptance.

Run the following workflow in a temporary PowerShell session, after unpacking the Desktop Release and verifying its checksum. Set the paths/port to the actual test fixture:

```powershell
$desktop = 'C:\path\to\verified\wms-desktop.exe'
$env:WMS_API_URL = 'http://127.0.0.1:61234'
$profileA = [guid]::NewGuid().ToString()
$profileB = [guid]::NewGuid().ToString()
$env:WMS_DESKTOP_QA_PROFILE = $profileA
$desktopA = Start-Process -FilePath $desktop -PassThru
$env:WMS_DESKTOP_QA_PROFILE = $profileB
$desktopB = Start-Process -FilePath $desktop -PassThru
```

The title displays the QA profile and fixture port. The only allowed origin is `http://127.0.0.1:<port>` (explicit high port, not the default WMS port). An invalid QA profile or address, or a WebView2 environment override, exits with code 2 before initializing WMS state. On Windows, QA also refuses to start if it finds a WebView2 policy key for the runtime folder/channel, browser arguments, or user-data folder, or if registry access fails. This read-only preflight checks both the current user and local machine in the 32- and 64-bit registry views. It is intentionally conservative: even a policy intended for another app blocks QA. On a managed PC, use a disposable policy-free Windows guest instead of changing its policy. The API client does not follow redirects or use HTTP proxies. Tokens stay in memory: the QA launch neither reads nor changes the normal Windows Credential Manager entry.

Profile-owned SQLite files, WebView2 data and logs are under `%LOCALAPPDATA%\WMS-QA\<UUID>\<port>`. Keep the same UUID and port when restarting a profile, sign in again with the same synthetic account, and do not explicitly sign out to simulate a crash: sign-out intentionally clears local pending writes. Use another UUID for a new run. Do not reuse a profile against a different fixture on a recycled port.

- Sign in to A and B using different synthetic accounts, select the same project, and confirm the QA title for each. Check Fit-up, Production, Visual and NDT before editing shared QC report metadata from both.
- Interrupt only one fixture client's transport (e.g. give B a private forwarding port, and stop/restart that fixture-only forwarder without changing B's URL). Update the same shared QC report from A; save the stale edit in B while offline. Close B, restore its transport, restart it with the same port and UUID, and sign in manually. Verify that B's outbox reports the conflict, preserves the exact edit, and does not overwrite A.
- After resolving the conflict explicitly, confirm both profiles see the expected metadata/result. Record actual UI steps, client logs and fixture-only server state, and note every unverified workflow.
- Close the two QA processes and their fixture only. Close the temporary PowerShell session to discard its environment overrides.
