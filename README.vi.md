# WMS — Hệ thống quản lý dự án hàn

[English](README.md) · **Tiếng Việt**

Quản lý dự án hàn cho kỹ sư và QC: thợ hàn và chứng chỉ, WPS, weld map,
pipeline mối hàn, NDT, vật liệu, ITP, HSE và milestone thương mại.
Desktop-first, Rust từ client tới server, PostgreSQL bên dưới.

WMS lo phần việc nằm giữa quy trình hàn và bộ hồ sơ được ký: ai được hàn, mối
nào, theo tài liệu nào, và ai đã ký duyệt. Mỗi thay đổi trạng thái được giữ lại
làm bằng chứng — append-only ở những chỗ cần — thay vì ghi đè lên dòng cũ.

| | |
|---|---|
| **Server** | Rust · Axum · SQLx · PostgreSQL 17, `127.0.0.1:5233` |
| **Desktop** | Rust · Dioxus Desktop, cache cục bộ và outbox ghi |
| **Manager** | Rust · panel quản trị, kho PostgreSQL `admin_*` |
| **Luật** | `wms-core` — hàm thuần, không IO, server và manager dùng chung |
| **Schema** | migration `0001`–`0044`, 61 bảng (60 nghiệp vụ + ledger) |
| **Chất lượng** | **716 test đã đăng ký**, gồm một smoke đồng bộ thường chạy riêng |

Lượt workspace đầy đủ gần nhất đạt 710 test trên PostgreSQL thử biệt lập; smoke đồng bộ chạy riêng cũng đã đạt. Bản thử giao diện đồng bộ và xem trước Excel đạt 185 test chọn lọc (158 Desktop, 27 API). Hai hồ sơ trên cùng máy Windows đã kiểm tra bản nháp ngoại tuyến, chờ máy chủ xác nhận và thao tác bàn phím ở bảng xem trước. Chưa xác nhận thao tác chọn và gửi tệp qua hộp thoại Windows.

## Phạm vi nghiệp vụ

| Nhóm | Nội dung |
|---|---|
| Thợ hàn | Danh sách, quá trình làm việc, lịch trống, hồ sơ đào tạo |
| Chứng chỉ | Chứng chỉ kèm đơn vị cấp, hiệu lực, trạng thái; năng lực được suy từ dữ liệu (`Eligible` / `NotJudged`), không mặc định là đạt |
| Dự án | Thành viên dự án, catalogue quyền `production.*`, phạm vi theo org |
| WPS | Tài liệu WPS, revision và file đính kèm |
| Weld map | Sổ bản vẽ và mối hàn (`weld_map_drawing_no` + `joint_no`), import theo bước |
| Pipeline mối hàn | Bảy bước append-only: Cutting → Dimension (trước hàn) → Fit-up → Welding → Visual → NDT → Dimension (sau hàn) |
| Bàn giao hai phe | Construction gửi (`production.submit`), QC chấm (`production.judge`); ACC đưa mối sang bước sau, REJ trả về bước sửa đã chỉ định |
| QC Data Control | Bằng chứng chỉ thêm, khóa tự nhiên theo dự án + số bản vẽ + số mối; hold, repair, inspection và maker-checker |
| NDT | Yêu cầu và kết quả NDT gắn với mối hàn |
| Vật liệu & bản vẽ | Sổ vật liệu theo heat number, cấp phát và xuất kho, revision bản vẽ |
| ITP | Tài liệu ITP, các dòng kiểm tra và ký duyệt |
| HSE | Sự kiện HSE, giấy phép, toolbox talk |
| Thương mại | Milestone, punch item, nhà cung cấp |
| Báo cáo | Ba mẫu báo cáo tiếng Việt với bảy cột bước; import và export XLSX |
| Dashboard | Read model theo dự án, suy dẫn lại mỗi lần gọi |

## Kiến trúc

```mermaid
flowchart LR
    D["wms-desktop<br/>Dioxus · cache SQLite · outbox"]
    M["wms-manager<br/>panel quản trị"]
    S["wms-server<br/>Axum · auth · idempotency · audit"]
    P[("PostgreSQL 17")]
    F["wms-file<br/>XLSX · PDF · DOCX"]
    C["wms-core<br/>luật thuần"]

    D -- "HTTPS + Idempotency-Key" --> S
    M -- "admin_* store" --> P
    S --> P
    S --> F
    S -. dùng chung luật .- C
```

### Workspace

Mười một crate, quan hệ phụ thuộc một chiều: crate luật không biết HTTP hay SQL,
và cả server lẫn manager đọc cùng một logic.

| Crate | Trách nhiệm |
|---|---|
| `wms-contract` | DTO và enum dùng chung |
| `wms-core` | Luật nghiệp vụ thuần và parser file |
| `wms-api` | HTTP client có kiểu và lỗi |
| `wms-sync` | Cache key, resource key, change feed, outbox |
| `wms-storage` | Cache/outbox SQLite và token store cục bộ |
| `wms-ui` | Design token và component Dioxus dùng chung |
| `wms-file` | Codec XLSX / PDF / DOCX |
| `wms-desktop` | Client Dioxus, điều hướng trong `app/`, control trong `ui/` và lưới chung trong `grid/` |
| `wms-server` | API Axum: auth, idempotency, audit, change feed, write gate |
| `wms-manager` | Panel quản trị và quản lý server |
| `wms-smoke` | Gate HTTP: parity, ghi, QC, idempotency |

### Những bảo đảm đáng biết

- **Chế độ bảo trì read-only.** Ghi bật mặc định; đặt `WMS_ENABLE_WRITES=false`
  sẽ không mount các route ghi vào router và OpenAPI catalogue thay vì chỉ từ chối lúc chạy.
- **Mọi lệnh ghi đều idempotent.** Mỗi verb nhận `Idempotency-Key`; replay trả
  đúng bytes đã lưu, dùng lại key với payload khác là `409`.
- **Org fence đứng trước.** Khác org, thiếu dòng hoặc đã xoá là `404`; cùng org
  nhưng thiếu membership hoặc quyền là `403`.
- **Xung đột hiện rõ.** Dòng mutable có cột `version` cho optimistic concurrency;
  bảng event append-only không xung đột.
- **Audit là bằng chứng, không phải dòng log.** Before/after được lưu dạng diff,
  đã bỏ mật khẩu.

## Bắt đầu nhanh

Yêu cầu: Windows 10/11, Rust 1.100.0 (`rustup` đọc `rust-toolchain.toml`),
PostgreSQL 17 binaries, Python 3 và PowerShell.

```powershell
git clone https://github.com/nguyenhoang287/welding-management-system.git
cd welding-management-system
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP "wms-target-$PID"

.\wms.ps1 doctor      # kiểm tra PostgreSQL, cargo, python
.\wms.ps1 db init     # tạo cluster PostgreSQL 17 cục bộ (một lần)
.\wms.ps1 up          # build và chạy server + desktop
.\wms.ps1 seed        # dự án mẫu để bấm thử
.\wms.ps1 test        # fmt, check, test, clippy
```

`wms.ps1` không bao giờ xoá database hay thư mục dữ liệu.

### Tài khoản đầu tiên

`.\wms.ps1 up` chạy migration và hỗ trợ tạo Admin đầu tiên. Với bản đóng gói, đặt
`WMS_DATABASE_URL`, `WMS_MIGRATIONS_DIR` trỏ tới thư mục SQL và `WMS_BOOTSTRAP_PASSWORD`
qua môi trường trước khi chạy `dist\rust\server\wms-server.exe --bootstrap-admin admin`.
Lệnh từ chối nếu đã có org hoặc app_user. Xoá biến mật khẩu sau khi chạy.
[Manager](docs/admin-panel.md) dùng tài khoản riêng, tạo bằng `wms-manager setup --username admin`.

## Chạy từng phần bằng tay

```powershell
# API (mặc định bật ghi; thêm -ReadOnly nếu cần chế độ bảo trì)
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/start-rust-server.ps1 `
  -DatabaseUrl "postgresql://wms:wms@127.0.0.1:5433/wms"

# Client desktop
cargo run --manifest-path rust/Cargo.toml -p wms-desktop -j 2
```

## Cấu hình

| Biến | Ý nghĩa |
|---|---|
| `WMS_DATABASE_URL` | Chuỗi kết nối PostgreSQL; bắt buộc ngoài môi trường Development |
| `WMS_BIND` | Địa chỉ lắng nghe, mặc định `127.0.0.1:5233` |
| `WMS_MIGRATIONS_DIR` | Thư mục migration, mặc định `db/migrations` |
| `WMS_ENABLE_WRITES` | Công tắc ghi (mặc định `true`; đặt `false`/`0`/`no` cho chế độ bảo trì read-only; kiêm điều khiển `export_log`) |
| `WMS_SHUTDOWN_FILE` | File manager ghi để yêu cầu server drain rồi thoát |
| `WMS_DB_STATEMENT_TIMEOUT_MS` | Timeout câu lệnh, mặc định `60000`; `0` là tắt |

Câu lệnh còn có lock timeout (5 giây) và idle-in-transaction timeout (60 giây).
Mỗi response mang `X-Request-Id`; `/healthz` và `/readyz` không ghi access log.

## Cổng chất lượng

Nếu chỉ sửa tài liệu, chạy `python scripts/check-baseline.py --quick` để kiểm tra liên kết, schema, danh sách crate và tổng test đã ghi mà không biên dịch. Khi sửa mã, thiết lập `WMS_TEST_CONNECTION` cho PostgreSQL thử đã migrate theo [AGENTS.md](AGENTS.md) rồi chạy đầy đủ.

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo deny --manifest-path rust/Cargo.toml --config deny.toml check
cargo test --manifest-path rust/Cargo.toml --workspace -j 2 -- --nocapture
python scripts/check-baseline.py
```

Máy 4–6 GB RAM nên giữ `-j 2` / `CARGO_BUILD_JOBS=2` và trỏ
`CARGO_TARGET_DIR` ra ngoài repo, xong thì xoá.

CI chỉ chạy Rust: dựng PostgreSQL 17 thật, chạy test workspace với `--nocapture`,
fail nếu probe database bị skip, kiểm tra mọi route đang mount đều trả lời, và
đóng gói `dist/rust/` thành artifact Windows. Một job riêng chạy `cargo-deny`
cho advisory, license và source.

Gói Rust trên Windows được tạo và đối chiếu SHA-256 trước khi thay thư mục hay
ZIP hiện có. Nếu bước công bố lỗi, script khôi phục các tệp cũ. Dùng
-OutputDirectory để đóng Debug vào thư mục riêng. Luồng kiểm thử dùng một cổng
loopback tạm và không dừng WMS đang chạy. Server đóng gói ghi log khởi động ở
WMS/server-logs trong LOCALAPPDATA; dùng -LogDirectory nếu cần đổi thư mục.

## Tài liệu

| Chủ đề | File |
|---|---|
| Hướng dẫn cho agent và kiểm tra | [AGENTS.md](AGENTS.md) |
| Migration và ledger | [db/AGENTS.md](db/AGENTS.md) |
| API contract và bảng endpoint | [docs/api-contract.md](docs/api-contract.md) |
| Vai trò, quyền và panel quản trị | [docs/admin-panel.md](docs/admin-panel.md) |
| Quy tắc UI cho màn desktop mới | [docs/desktop-ui-rules.md](docs/desktop-ui-rules.md) |
| Hướng dẫn điền Settings của Manager | [docs/manager-settings-guide.md](docs/manager-settings-guide.md) |
| Sync desktop, cache và change feed | [docs/desktop-sync-rules.md](docs/desktop-sync-rules.md) |
| Kiểm thử Desktop Release biệt lập | [docs/desktop-qa-profile.md](docs/desktop-qa-profile.md) |

## Trạng thái

WMS là hệ thống thuần Rust (server Axum, client Dioxus Desktop, manager Dioxus/CLI)
trên PostgreSQL 17. Các tài liệu kế hoạch và hồ sơ cutover cũ được giữ trong git history.

## Giấy phép

GNU Affero General Public License v3.0 (AGPL-3.0). Dùng, nghiên cứu, sửa và chia
sẻ tự do, kể cả trong doanh nghiệp.

Nếu muốn nhúng WMS vào sản phẩm đóng hoặc chạy như dịch vụ mà không mở mã thay
đổi theo AGPL, cần license thương mại: ng.huyhoang287@gmail.com.