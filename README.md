# WMS — Welding Management System

**English** · [Tiếng Việt](README.vi.md)

Welding project control for welding engineers and QC teams: welders and their
qualifications, WPS, weld maps, the joint pipeline, NDT, materials, ITP
sign-off, HSE and commercial milestones. Desktop-first, Rust end to end,
PostgreSQL underneath.

WMS covers the work between the welding procedure and the signed dossier: who
may weld, on which joint, under which document, and who signed it off. State
changes are kept as evidence — append-only where it matters — rather than
overwritten in place.

| | |
|---|---|
| **Server** | Rust · Axum · SQLx · PostgreSQL 17, `127.0.0.1:5233` |
| **Desktop** | Rust · Dioxus Desktop, local cache and write outbox |
| **Manager** | Rust · admin panel, SQLite (`admin.db`) or PostgreSQL `admin_*` store |
| **Rules** | `wms-core` — pure functions, no IO, shared by server and manager |
| **Schema** | migrations `0001`–`0041`, 66 tables (65 business + ledger) |
| **Quality** | **715 PASS / 0 fail**, `fmt` · `check` · `clippy` · `cargo-deny` clean |

## What it covers

| Area | Capability |
|---|---|
| Welders | Roster, employment history, availability and training records |
| Qualifications | Certificates with issuer, validity and status; eligibility is judged from the data (`Eligible` / `NotJudged`), never assumed |
| Projects | Membership, the `production.*` permission catalogue, org-scoped access |
| WPS | WPS documents, revisions and files |
| Weld maps | Drawing and joint register (`weld_map_drawing_no` + `joint_no`), stage import |
| Joint pipeline | Seven append-only stages: Cutting → Dimension (before) → Fit-up → Welding → Visual → NDT → Dimension (after) |
| Two-party flow | Construction submits (`production.submit`), QC judges (`production.judge`); an accept moves the joint forward, a reject returns it to a named rework target |
| QC Data Control | 19 endpoints of append-only evidence keyed by project, drawing number and joint number; holds, repairs, inspections and maker-checker approval |
| NDT | Requests and results tied to the joint |
| Materials & drawings | Heat-number material register, allocations and issues, drawing revisions |
| ITP | ITP documents, lines and sign-offs |
| HSE | HSE events, permits, toolbox talks |
| Commercial | Milestones, punch items, suppliers |
| Reports | Three Vietnamese report layouts with the seven stage columns; XLSX import and export |
| Dashboard | Per-project read model derived on every request |

## Architecture

```mermaid
flowchart LR
    D["wms-desktop<br/>Dioxus · SQLite cache · outbox"]
    M["wms-manager<br/>admin panel"]
    S["wms-server<br/>Axum · auth · idempotency · audit"]
    P[("PostgreSQL 17")]
    F["wms-file<br/>XLSX · PDF · DOCX"]
    C["wms-core<br/>pure rules"]

    D -- "HTTPS + Idempotency-Key" --> S
    M -- "admin_* store" --> P
    S --> P
    S --> F
    S -. shared rules .- C
```

### Workspace

Eleven crates, one direction of dependency: the rules crate knows nothing about
HTTP or SQL, and both the server and the manager read the same logic.

| Crate | Responsibility |
|---|---|
| `wms-contract` | Shared DTOs and enums |
| `wms-core` | Pure business rules and file parsers |
| `wms-api` | Typed HTTP client and errors |
| `wms-sync` | Cache keys, resource keys, change feed, outbox |
| `wms-storage` | SQLite cache/outbox and local token store |
| `wms-ui` | Design tokens and shared Dioxus components |
| `wms-file` | XLSX / PDF / DOCX codecs |
| `wms-desktop` | Dioxus desktop client; `grid.rs` is the shared grid engine |
| `wms-server` | Axum API: auth, idempotency, audit, change feed, write gates |
| `wms-manager` | Admin panel and server management |
| `wms-smoke` | HTTP gates: parity, writes, QC, idempotency |

### Guarantees

- **Writes are gated.** `WMS_ENABLE_WRITES=true` opens the door and
  `WMS_WRITE_MODULES` picks the rooms; a disabled module's routes are absent
  from the router, not merely refused at runtime.
- **Every write is idempotent.** Each verb takes an `Idempotency-Key`; a replay
  returns the bytes that were stored, and reusing a key with a different
  payload is a `409`.
- **The org fence comes first.** A different org, a missing row or a deleted
  row is a `404`; the same org without membership or permission is a `403`.
- **Conflicts are explicit.** Mutable rows carry a `version` column for
  optimistic concurrency; append-only event tables do not conflict.
- **Audit is a record, not a log line.** Before/after documents are stored as
  a diff, with passwords removed.

## Quick start

Requirements: Windows 10/11, Rust 1.100.0 (installed by `rustup` from
`rust-toolchain.toml`), PostgreSQL 17 binaries, Python 3 and PowerShell.

```powershell
git clone https://github.com/nguyenhoang287/welding-management-system.git
cd welding-management-system

.\wms.ps1 doctor      # PostgreSQL, cargo and python are present
.\wms.ps1 db init     # create the local PostgreSQL 17 cluster (once)
.\wms.ps1 up          # build and start the server and the desktop app
.\wms.ps1 seed        # sample project to click through
.\wms.ps1 test        # fmt, check, test, clippy
```

`wms.ps1` never deletes a database or a data directory.

### The first account

A fresh database has no `app_user`, and every account route needs an Admin who
is already signed in. Create that account once:

```powershell
# The password comes from the environment, never from argv.
$env:WMS_BOOTSTRAP_PASSWORD = "<password>"
dist\rust\server\wms-server.exe --bootstrap-admin admin
Remove-Item Env:\WMS_BOOTSTRAP_PASSWORD
```

The command refuses to run when `org` or `app_user` already has rows, so it
cannot overwrite a live install. The manager panel keeps a separate account
table (`admin_user`), created with `wms-manager setup --username admin`.

## Run the pieces by hand

```powershell
# API with writes enabled
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/start-rust-server.ps1 `
  -DatabaseUrl "postgresql://wms:wms@127.0.0.1:5433/wms" -EnableWrites

# Desktop client
cargo run --manifest-path rust/Cargo.toml -p wms-desktop -j 2
```

## Configuration

| Variable | Purpose |
|---|---|
| `WMS_DATABASE_URL` | PostgreSQL connection string; required outside Development |
| `WMS_BIND` | Listen address, default `127.0.0.1:5233` |
| `WMS_MIGRATIONS_DIR` | Migration folder, default `db/migrations` |
| `WMS_ENABLE_WRITES` | Master write switch; only `true`, `1` or `yes` enable it |
| `WMS_WRITE_MODULES` | CSV of `materials`, `production`, `registers`, `workforce`, `projects`, `accounts`, `tasks`, `notifications`, `attachments`, `qc`, `wps`; empty means all |
| `WMS_ENABLE_EXPORT_LOGGING` | Record exports in `export_log` |
| `WMS_SHUTDOWN_FILE` | File the manager writes to request a graceful drain |
| `WMS_DB_STATEMENT_TIMEOUT_MS` | Statement timeout, default `60000`; `0` disables it |

Statements are also guarded by a lock timeout (5 s) and an idle-in-transaction
timeout (60 s). Responses carry `X-Request-Id`; `/healthz` and `/readyz` stay
out of the access log.

## Quality gates

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo deny --manifest-path rust/Cargo.toml --config deny.toml check
cargo test --manifest-path rust/Cargo.toml --workspace -j 2
python scripts/check-baseline.py
```

On a 4–6 GB machine keep `-j 2` / `CARGO_BUILD_JOBS=2` and point
`CARGO_TARGET_DIR` outside the repository, then delete it after the gate.

CI is Rust-only: it starts a real PostgreSQL 17, applies `db/migrations` to the
fresh cluster with the server's `--migrate` step (a second run must report
"already up to date"), runs the workspace tests with `--nocapture`, fails when a
database probe skips, checks that every mounted route answers, and packages
`dist/rust/` as a Windows artifact. A separate job runs `cargo-deny` for
advisories, licences and sources.

## Documentation

| Topic | File |
|---|---|
| API contract and endpoint table | `docs/api-contract.md` |
| Roles, permissions and the admin panel | `docs/admin-panel.md` |
| UI rules for a new desktop screen | `docs/desktop-ui-rules.md` |
| Filling in the manager's Settings screen | `docs/manager-settings-guide.md` |
| Desktop sync, cache and change feed | `docs/desktop-sync-plan.md` |
| Cutover matrix and P5 evidence | `docs/rust-cutover-matrix.md`, `docs/p5-cutover.md`, `docs/p5-manager-parity.md` |
| The removed .NET history | `docs/dotnet-removed.md` |

Files named `docs/*plan*.md` describe earlier migration phases; read them as
history.

## Status

The repository became Rust-only on 1 December 2026, after the P5 cutover. The
C#/.NET source, tests, archive and build scripts are gone; local git history
holds the final .NET tree. Rust is the production write owner behind
`WMS_ENABLE_WRITES`.

## License

GNU Affero General Public License v3.0 (AGPL-3.0). Use, study, modify and share
the software freely, including inside a business.

If you want to embed WMS in a closed-source product, or run it as a service
without publishing your changes under the AGPL, a commercial license is
available: ng.huyhoang287@gmail.com.