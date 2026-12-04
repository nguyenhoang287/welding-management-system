# WMS — Welding Management System (Rust-only)

Hệ thống quản lý dự án hàn cho kỹ sư/QC: thợ hàn, chứng chỉ, dự án, WPS, NDT, vật liệu,
ITP sign-off, HSE và milestone thương mại. **Desktop-first**: client Dioxus, server Axum
và server manager đều viết bằng Rust, dùng PostgreSQL.

Từ 01/12/2026 repo chỉ còn Rust. Toàn bộ mã C#/.NET (source, test, archive, rollback
binary và script build liên quan) đã được xoá sau P5 cutover. Chi tiết: `docs/dotnet-removed.md`.

| | |
|---|---|
| **Server** | Rust/Axum, API `http://127.0.0.1:5233`, catalogue `GET /openapi/v1.json`, PostgreSQL `5433`, 59 bảng (58 nghiệp vụ + `schema_migration`) qua migration 0025 |
| **Client** | Rust + Dioxus Desktop (`rust/wms-desktop`) |
| **Manager** | Rust (`rust/wms-manager`), backend SQLite (`admin.db`) hoặc PostgreSQL admin store |
| **Rules** | `rust/wms-core` — luật thuần, không IO/framework; server và manager dùng chung |
| **Conflicts** | Optimistic concurrency trên cột `version`; bảng event append-only không conflict |
| **Status** | P5 cutover xong 01/12/2026; Rust là production write owner khi `WMS_ENABLE_WRITES=true`. Gate gần nhất (04/12/2026): **644 PASS / 0 fail**, fmt/check/clippy PASS. CI Rust-only, tự initdb PostgreSQL 17 và fail nếu probe DB bị skip. |

## Layout

```
rust/                 11-crate workspace
  wms-contract/       JSON DTO/enums dùng chung
  wms-core/           luật thuần (không IO/framework)
  wms-api/            HTTP client + typed errors
  wms-sync/           cache keys, outbox, change feed, resource keys
  wms-storage/        SQLite cache/outbox + local token store
  wms-ui/             design token + component Dioxus dùng chung (desktop + manager)
  wms-file/           codec XLSX/PDF/DOCX
  wms-desktop/        client Dioxus Desktop; grid.rs là engine bảng tính dùng chung Data Control/QC
  wms-server/         API Axum/SQLx: write modules sau flag, idempotency, audit, change feed
  wms-manager/        quản lý server/admin (SQLite hoặc PostgreSQL admin_* store); pages/ chứa các màn hình
  wms-smoke/          parity/write/QC/idempotency gate qua HTTP thật
db/
  migrations/         migration server, ledger `schema_migration`, tới 0025 (59 bảng, gồm ledger)
  migrations-admin/   ledger riêng `admin_schema_migration` (admin_* + manager backup_history)
docs/                 API contract, kế hoạch, ma trận cutover, bằng chứng P5
scripts/              tiện ích verify/seed (Python/PowerShell), không build .NET
```

## Build and test

Giới hạn RAM 4–6 GB: `-j 2` / `CARGO_BUILD_JOBS=2`; dùng `CARGO_TARGET_DIR` ngoài repo và xoá sau gate.

```powershell
$env:CARGO_TARGET_DIR="C:/Users/NguyenHoang287/AppData/Local/Temp/opencode/wms-cargo-target"
$env:CARGO_BUILD_JOBS="2"
$env:WMS_TEST_CONNECTION="Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo deny --manifest-path rust/Cargo.toml --config deny.toml check
cargo test --manifest-path rust/Cargo.toml --workspace -j 2
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/verify-rust.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/build-rust-release.ps1 -Configuration Release
```

`verify-rust.ps1` chạy gate Rust + smoke, đóng gói chỉ `dist/rust/`. `rust-toolchain.toml` pin
Rust 1.100.0 cho cả máy dev và CI; `scripts/check-baseline.py` chặn docs lệch migration/bảng/test.
CI có thêm job `dependency-policy` chạy `cargo-deny` (advisory/license/source). Mọi script launch
server/desktop/test đều ẩn cửa sổ. Smoke có xác thực cần `WMS_PASSWORD` qua env; không lưu
mật khẩu trong source/package. Không cần .NET SDK.
## Bắt đầu từ đầu (một entry point)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 doctor   # kiểm tra: PG, cargo, python
powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 db init  # tạo cluster PostgreSQL 17 lần đầu
powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 up       # build + chạy server + desktop
powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 seed    # dự án mẫu để bấm thử
powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 test    # gate: fmt, check, test, clippy
```

`wms.ps1` gom các bước setup vốn nằm rải rác ở README, `AGENTS.md`, `rust/scripts/*.ps1`
và CI. Nó không bao giờ xoá database hay thư mục dữ liệu.

**Tài khoản app đầu tiên:** một database trống không có `app_user`, mà mọi route tạo
tài khoản đều cần một Admin đã đăng nhập. Vậy nên tạo bằng tay, một lần:

```powershell
# Mật khẩu qua biến môi trường, KHÔNG nằm trên argv (đọc được từ process list).
$env:WMS_BOOTSTRAP_PASSWORD = "<mat-khau>"; # xoá biến sau khi dùng
dist\rust\server\wms-server.exe --bootstrap-admin admin
```

Lệnh này từ chối chạy khi `org` hoặc `app_user` đã có dòng, nên nó không bao giờ
ghi đè tài khoản đang chạy. Tài khoản quản trị của panel (`admin_user`) là của
`wms-manager`, tạo riêng bằng `wms-manager setup --username admin`.

## Chạy server
## Chạy server

## Chạy server

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/start-rust-server.ps1 -DatabaseUrl "postgresql://wms:wms@127.0.0.1:5433/wms" -EnableWrites
```

`WMS_ENABLE_WRITES` bật ghi; `WMS_WRITE_MODULES` chọn module (để trống = tất cả).
`WMS_MIGRATIONS_DIR` mặc định `db/migrations`. Cổng 5232/.NET không còn tồn tại.

## Tài liệu

| Cần tìm | Ở đâu |
|---|---|
| API contract (bảng tổng hợp endpoint) | `docs/api-contract.md` |
| Phân quyền / panel | `docs/admin-panel.md` |
| Sync/outbox/change feed | `docs/desktop-sync-plan.md` |
| Ma trận cutover | `docs/rust-cutover-matrix.md` |
| Bằng chứng P5 | `docs/p5-cutover.md`, `docs/p5-manager-parity.md` |
| Lịch sử xoá C# | `docs/dotnet-removed.md` |

Các file `docs/*plan*.md` cũ mô tả giai đoạn migration; chỉ đọc để hiểu lịch sử.
