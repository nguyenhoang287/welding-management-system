# WMS — Welding Management System (rebuild)

Multi-user system for welding engineers and QC: welder records, qualifications,
projects, welding procedures, NDT, materials, ITP sign-off, HSE and commercial
milestones. **Desktop first** — the current client is a Windows WPF + Blazor WebView
application. **Direction from 24/11/2026:** migrate the product to Rust with Dioxus
Desktop; the browser/PWA client is removed from the roadmap and becomes archive-only.
Rust desktop is completed first, then the Rust server API and a separate server manager.

| | |
|---|---|
| **Server** | ASP.NET Core on the internal server (LAN + VPN). PostgreSQL, one database; 56 server tables after migration 0021 (the shared dev database also has 10 panel tables after admin migration 0002) |
| **Client (current)** | Rust + Dioxus Desktop (`rust/wms-desktop`, default API `http://127.0.0.1:5233`). The WPF client is archived in `archive/dotnet-20261130/`; `dist/desktop` is rollback only |
| **Rules** | `WMS.Domain` — a **verbatim copy** of the old system's 39 pure rule files. The server and the browser run the *same* code |
| **Conflicts** | Optimistic concurrency on a `version` column; append-only event tables never conflict |
| **Status** | Wave 0 + Wave 1 **closed** (2026-10-24); Wave 2D (desktop) **closed** (2026-10-25). Rust desktop parity (25/11/2026): registers CRUD/import/export, outbox 409 conflict, QC import/export + qualification + job approval/report. Rust Axum server: **30/30 shadow read paths PASS** trên .NET ↔ Rust cùng DB; cross-auth và QC write smoke PASS. Các nhóm write (materials, production, registers, workforce, projects, accounts, tasks, notifications, attachments, QC) chỉ mount khi `WMS_ENABLE_WRITES=true` và được chọn bởi `WMS_WRITE_MODULES`; mặc định vẫn read-only. `.NET` remains the production write owner; chưa có production cutover. Package `dist/rust/wms-server-Release.zip` build 28/11/2026 là bản CŨ, thiếu route workforce — parity phải build từ working tree. Last measured .NET gates (28/11/2026): **668 Domain + 323 Server + 108 Admin + 91 UI** tests (`dotnet build WMS.sln` 0 warning/0 error). Rust gates chạy trên PostgreSQL dev 5433 (fmt --check, check, clippy `-D warnings`, workspace test + live smoke); full workspace hiện **564 PASS / 0 fail** (`wms-core` 150, `wms-server` 165, manager 49, desktop 85), fmt/clippy `-D warnings` PASS. Without `WMS_TEST_CONNECTION`, DB tests skip at discovery. CI (`.github/workflows/ci.yml`) is Rust-only: it runs those gates on `windows-latest`, starts PostgreSQL 17 natively and fails the job if a gated DB probe silently skips. It uploads `wms-rust-win-x64` from `dist/rust` as a CI artifact. Authenticated smoke tests require `WMS_PASSWORD` for an authorized account and `WMS_TEST_CONNECTION`; neither secret is embedded. The Rust server manager (`wms-manager`) runs on SQLite rollback or the panel's PostgreSQL `admin_*` store (`--postgres-url` / `WMS_MANAGER_DATABASE_URL`); CLI and UI sessions live in Windows Credential Manager (scoped to backend + data dir; UI "Remember" uses `CRED_PERSIST_SESSION`, never a plaintext session file). Members, project roles, app accounts, live app sessions and My Account now have real Manager pages on both backends; the SQLite mirror is labelled locally and never claims to write the live database. |

## Layout

```
src/
  WMS.Domain/        pure business rules — no IO, no project references
  WMS.Application/   contracts shared by the server and the client
  WMS.Server/        ASP.NET Core API; owns the data; embeds the SQL migrations
  WMS.Web/           legacy Blazor WebAssembly host — archive-only, no new work
  WMS.Web.UI/        current shared UI — desktop use only during migration
  WMS.Desktop/       current Windows WPF + BlazorWebView client
rust/                 11-crate workspace
  wms-contract/       JSON DTOs/enums shared with the desktop
  wms-core/           pure business/manager rules — no IO/framework
  wms-api/            HTTP client and typed errors
  wms-sync/           cache keys, outbox, change feed, resource keys
  wms-storage/        SQLite cache/outbox and local token store
  wms-ui/             design tokens/shared Dioxus components (desktop + manager)
  wms-file/           XLSX/PDF/DOCX report and register codecs
  wms-desktop/        Dioxus Desktop client
  wms-server/         Axum/SQLx API: shadow reads, /readyz, change feed parity,
                      flagged write modules behind WMS_ENABLE_WRITES
  wms-manager/        independent server manager/admin process (SQLite rollback
                      or the panel's PostgreSQL admin_* store)
  wms-smoke/          real-HTTP parity/write/QC/idempotency gates
legacy/             archived browser/WASM host — not a deliverable
tests/
  WMS.Domain.Tests/  pure rule suite, 668 cases
  WMS.Server.Tests/  migration-file rules, integration tests and HTTP endpoint tests
                     (WebApplicationFactory) — all against a real PostgreSQL
db/
  migrations/        0001_initial.sql — 42 tables; subsequent migrations through 0021
                     — 56 server tables including the migration ledger
  migrations-admin/  panel/manager SQL on its own ledger (admin_schema_migration):
                     0001 admin_* tables, 0002 manager backup_history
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
| Đánh giá và lộ trình áp dụng QC Data Control vào WMS | [`docs/qc-data-control-assessment-plan.md`](docs/qc-data-control-assessment-plan.md) |
| Chuyển WMS sang Rust — desktop trước, server quản trị sau | [`docs/rust-desktop-server-plan.md`](docs/rust-desktop-server-plan.md) |
| Kế hoạch app desktop Windows — kiến trúc, việc, đóng gói (Wave 2D) | [`docs/desktop-plan.md`](docs/desktop-plan.md) |
| API contract — 192 endpoint trong bảng tổng hợp (109 đang chạy, gồm 18 QC), 2 mô hình ghi | [`docs/api-contract.md`](docs/api-contract.md) |
| Schema cũ → mới, 42 bảng, 9 câu hỏi mở | [`db/README.md`](db/README.md) |
| Phạm vi nghiệp vụ — 9 nhóm, theo từng nhóm endpoint | [`docs/api-contract.md`](docs/api-contract.md) §3 |

## Build and test

```powershell
.\scripts\dev-fast.ps1                 # build + test + start server and .NET desktop (no browser)
cargo fmt --manifest-path rust/Cargo.toml --all
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/verify-rust.ps1
```

`verify-rust.ps1` builds desktop/server/manager, starts Rust on 5233 with a hidden window,
runs shadow-read + idempotency smoke against the `.NET` reference on 5232, and packages
only `dist\rust\`. It never replaces the `.NET` rollback package. Shadow/QC smoke needs
PostgreSQL dev on 5433; production backup/restore/cutover remain disabled. The launcher
inherits `$env:WMS_TEST_CONNECTION`, so the server it starts sees the same database the
test suite used.

CI (`.github/workflows/ci.yml`) runs the Rust gates on `windows-latest` with PostgreSQL 17
started natively and `WMS_TEST_CONNECTION` set, and fails the job when the gated tests are
skipped at discovery instead of passing silently. The Rust job packages the three binaries
and uploads the `wms-rust-win-x64` artifact. `verify-rust.ps1` requires `WMS_PASSWORD` for
the authenticated shadow/idempotency/cross-auth smoke tests; use an authorized account and
supply the password through the environment, never a source file or package.

The packaged server launcher uses `ConnectionString.ps1` to convert Npgsql configuration
to a PostgreSQL URL without corrupting reserved characters. The package runs the
connection-string regression test before zipping and stages the helper beside the launcher;
a URL is never placed on the process command line. Package parity on 28/11/2026:
**13/13 endpoints, 0 diff**, plus idempotency and cross-auth.

Requires the .NET 10 SDK at `%LOCALAPPDATA%\Microsoft\dotnet` and a Rust toolchain.
`scripts/dev-fast.ps1` and the verification helpers run build/test/server processes with
hidden windows; do not replace them with commands that flash a console.

Apply the schema to a database:

```powershell
dotnet run --project src/WMS.Server -c Release -- --migrate
```

The migrations are embedded in the server assembly and recorded in a `schema_migration`
ledger with a checksum. A file edited after it ran is refused rather than re-run —
a migration that has run is a historical record.

## The one rule that shapes everything

`WMS.Domain` holds pure business rules with no IO or project references. During the
.NET-to-Rust migration, those rules are the reference baseline; the Rust replacement
(`wms-core`) must preserve their decisions and be covered by parity tests. Do not add
a dependency to `WMS.Domain`: it is duplicated into the current desktop and server,
and the layering test
(`tests/WMS.Domain.Tests/Architecture/DependencyDirectionTests.cs`) fails when that
boundary is broken.

**Rules coverage is tracked per table/feature.** Material rules already exist; some
ITP/HSE/commercial tables still need their own Domain rules. Use the current
implementation plan rather than assuming the original “nine new tables” list is
still an accurate inventory.
