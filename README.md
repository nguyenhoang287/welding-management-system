# WMS — Welding Management System (rebuild)

Multi-user system for welding engineers and QC: welder records, qualifications,
projects, welding procedures, NDT, materials, ITP sign-off, HSE and commercial
milestones. **Desktop first** — the office desktop is the primary client: a Windows
desktop application (WPF + Blazor WebView, Wave 2D) sharing one UI library
with the browser client. The browser client stays a Blazor WebAssembly PWA; the mobile
client (Android) comes later, against the same server and the same API contract.

| | |
|---|---|
| **Server** | ASP.NET Core on the internal server (LAN + VPN). PostgreSQL, one database, 47 tables |
| **Client** | Blazor — one shared UI library (`WMS.Web.UI`), two hosts: the Windows desktop app (`src/WMS.Desktop`, `scripts/build-desktop.ps1` packs a self-contained single-file build) and the WebAssembly browser client; Android later, same API |
| **Rules** | `WMS.Domain` — a **verbatim copy** of the old system's 39 pure rule files. The server and the browser run the *same* code |
| **Conflicts** | Optimistic concurrency on a `version` column; append-only event tables never conflict |
| **Status** | Wave 0 + Wave 1 **closed** (2026-10-24); Wave 2D (desktop) **closed** (2026-10-25): the desktop app runs the shared UI, the session survives restarts under DPAPI, and CI publishes it as an artifact on every push to main. 432 domain tests + 138 server tests on a real PostgreSQL. The work breakdown is [`docs/implementation-plan.md`](docs/implementation-plan.md) |

## Layout

```
src/
  WMS.Domain/        pure business rules — no IO, no project references
  WMS.Application/   contracts shared by the server and the client
  WMS.Server/        ASP.NET Core API; owns the data; embeds the SQL migrations
  WMS.Web/           Blazor WebAssembly PWA (the browser host)
  (planned, W2D)     WMS.Web.UI — the shared UI library · WMS.Desktop — WPF + BlazorWebView
tests/
  WMS.Domain.Tests/  the old domain suite, 395 cases
  WMS.Server.Tests/  migration-file rules, integration tests and HTTP endpoint tests
                     (WebApplicationFactory) — all against a real PostgreSQL
db/
  migrations/        0001_initial.sql — 42 tables; 0002_auth.sql — sessions and project access
  README.md          the old SQLite schema mapped to the new one, table by table
docs/
  api-contract.md        the HTTP contract every client codes against
  desktop-plan.md        the Windows desktop app: architecture, tasks, packaging (Wave 2D)
  implementation-plan.md the work breakdown: every task, its files, its "done when"
```

## Where things are

| Cần tìm | Ở đâu |
|---|---|
| Kế hoạch triển khai chi tiết (mã việc, file, "xong khi") | [`docs/implementation-plan.md`](docs/implementation-plan.md) |
| Kế hoạch app desktop Windows — kiến trúc, việc, đóng gói (Wave 2D) | [`docs/desktop-plan.md`](docs/desktop-plan.md) |
| API contract — 132 endpoint, 2 mô hình ghi, hợp đồng PWA | [`docs/api-contract.md`](docs/api-contract.md) |
| Schema cũ → mới, 42 bảng, 9 câu hỏi mở | [`db/README.md`](db/README.md) |
| Phạm vi nghiệp vụ — 9 nhóm, theo từng nhóm endpoint | [`docs/api-contract.md`](docs/api-contract.md) §3 |

## Build and test

```powershell
.\scripts\build.ps1
.\scripts\test.ps1
```

Requires the .NET 10 SDK at `%LOCALAPPDATA%\Microsoft\dotnet`.

Apply the schema to a database:

```powershell
dotnet run --project src/WMS.Server -c Release -- --migrate
```

The migrations are embedded in the server assembly and recorded in a `schema_migration`
ledger with a checksum. A file edited after it ran is refused rather than re-run —
a migration that has run is a historical record.

## The one rule that shapes everything

`WMS.Domain` is copied, not rewritten. It is 39 files of pure functions — no IO,
no project references, no framework — and both the server and the browser
reference it. That is why the browser can show a certificate's status, or judge a
weld against the certificate that was valid on the day it was made, without a
second implementation of those rules in another language.

**Do not add a dependency to `WMS.Domain`.** A dependency there is duplicated into
every client and into the server, and the layering test
(`tests/WMS.Domain.Tests/Architecture/DependencyDirectionTests.cs`) fails the
build when it happens.

**The nine new tables need their own rules.** `WMS.Domain` has no rules for
`material_item`, `permit`, `itp_line` or `milestone` yet. Until it does, those
tables have no shared rules and the browser would have to call the server for
every check — which is the whole reason the client is Blazor and not React. That
work is `W2-01`…`W2-04` in the implementation plan.
