# WMS · Hướng dẫn cho agent

WMS quản lý dự án hàn cho kỹ sư và QC. Desktop Dioxus, API Axum, manager Dioxus/CLI, PostgreSQL 17.
Chạy lệnh PowerShell từ gốc repo. Bắt đầu bằng `git status --short --branch` và xem diff liên quan.
Giữ phần sửa có sẵn của người dùng, chỉ stage đúng phần mình làm. **Commit local, chỉ push khi được yêu cầu.**
`.agents/` là metadata riêng. Không dùng làm tài liệu dự án. Không chỉnh trực tiếp file sinh trong `dist/`.

## Chọn đúng phần cần đọc

Đọc hướng dẫn theo hàng liên quan, kể cả khi sửa từ crate khác. Nếu mô tả lệch, đối chiếu mã và test hiện tại.

| Việc | Nơi bắt đầu | Hướng dẫn và kiểm tra |
|---|---|---|
| Luật nghiệp vụ, QC, Production, WPS, import | `wms-core`, DTO trong `wms-contract`, codec trong `wms-file` | [Luật và test từng nghiệp vụ](rust/wms-core/AGENTS.md) |
| Endpoint, OpenAPI, audit, dashboard | `wms-server/src/routes/router.rs`, client `wms-api/src/endpoints.rs` | [Quy tắc server](rust/wms-server/AGENTS.md) và [hợp đồng API](docs/api-contract.md) §1, §3 liên quan, §6 |
| Phân quyền, tài khoản | `wms-core/src/security/`, `wms-server/src/permission_gate.rs` | [Quản trị](docs/admin-panel.md), [vai trò dự án](db/migrations/0006_project_roles.sql), test `org_fence` và `users_contract` |
| Desktop, bảng, cửa sổ, CSS | `wms-desktop/src/app.rs`, `ui/`, `grid/`, `wms-ui` | [Quy tắc giao diện](docs/desktop-ui-rules.md) đến hết §9, test `style_contract` và `grid::` |
| Outbox, cache, change feed | `wms-sync`, `wms-api/src/outbox.rs`, `wms-storage`, `wms-server/src/changes/` | [Quy tắc đồng bộ](docs/desktop-sync-rules.md) và API §1.7, §5.1, §5.4 |
| Manager, vận hành, backup | `wms-manager/src/`, `wms-core/src/manager/` | [Quản trị](docs/admin-panel.md), [Settings](docs/manager-settings-guide.md), test `wms-manager` |
| Schema, migration, ledger | `db/migrations/` hoặc `db/migrations-admin/` | [Quy tắc PostgreSQL](db/AGENTS.md) |
| Lệnh dev, CI, release | [wms.ps1](wms.ps1), [CI](.github/workflows/ci.yml), [scripts Rust](rust/scripts/) | [Lệnh và smoke](#kiểm-tra) |

Đường dẫn crate tính từ [rust/](rust/Cargo.toml). Dùng `git ls-files` và `git grep -n` để tìm file, hàm và test được theo dõi.

## Giữ các ranh giới này

- Luật nghiệp vụ thuần và test ở `wms-core`, không IO hay framework. Comment code bằng tiếng Anh, giải thích lý do. Comment migration bằng tiếng Việt. Chỉ thêm migration mới.
- Mọi ghi nghiệp vụ qua `wms-server`, có audit và idempotency. Giữ đúng bytes và key khi retry. Desktop ghi qua outbox, import/export chỉ online. Sign-out xoá cache và hàng chờ.
- Tra dự án theo mã, tổ chức và trạng thái chưa xoá trước khi xét quyền. Khác org, thiếu hoặc đã xoá trả 404. Cùng org thiếu tư cách thành viên hoặc quyền trả 403. Tách kho tài khoản app và manager.
- Mật khẩu chỉ qua biến môi trường, không ghi vào mã, log hay gói phát hành. Chạy tiến trình ẩn cửa sổ (`CreateNoWindow` hoặc `-WindowStyle Hidden`). Không tác động DB thật khi thử nghiệm.

## Kiểm tra

**Chỉ sửa tài liệu** → `python scripts/check-baseline.py --quick` và `git diff --check`. Chế độ nhanh dùng Cargo metadata, không biên dịch hay chạy test Rust.
**Sửa script kiểm tra** → `python -m unittest discover -s scripts/tests`. Với launcher PowerShell, chạy thêm `.\rust\scripts\tests\ConnectionString.Tests.ps1`.
**Sửa mã** → chạy test hẹp khi lặp, rồi chạy bộ kiểm tra dưới đây. Dùng một Cargo tại một thời điểm, tối đa 2 job cho máy 4–6 GB. Giữ cùng target ngoài repo suốt lượt kiểm tra. Sau đó chỉ dọn thư mục tạm do mình tạo.

```powershell
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP "wms-target-$PID"
.\wms.ps1 doctor
# Chỉ dùng khi đã xác nhận đây là DB dev có schema hiện hành. Không dùng cluster cũ 5432.
$env:WMS_TEST_CONNECTION = 'Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms'
cargo test --manifest-path rust/Cargo.toml -p wms-server --test users_contract
```

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo deny --manifest-path rust/Cargo.toml --config deny.toml check
cargo test --manifest-path rust/Cargo.toml --workspace -j 2 -- --nocapture
python scripts/check-baseline.py
git diff --check
```

- Kiểm tra output test để phát hiện probe bỏ qua DB. `--list` chỉ đếm test. Khi báo kết quả, nêu rõ lệnh đã chạy, lỗi và phần chưa kiểm chứng.
- API dev `127.0.0.1:5233`, PostgreSQL `5433`, PGDATA dev `D:/pgdata-wms`. `.\wms.ps1 up` có migrate và bootstrap. `seed` ghi dữ liệu. Xem [README tiếng Việt](README.vi.md) trước khi khởi tạo.
- [verify-rust.ps1](rust/scripts/verify-rust.ps1) kiểm tra, build, smoke và đóng gói. `-SkipSmoke` bỏ smoke. [build-rust-release.ps1](rust/scripts/build-rust-release.ps1) hỗ trợ `-Package manager -Configuration Release`. Rebuild `dist/rust/manager` sau mỗi sửa UI manager.
- [wms-smoke](rust/wms-smoke/src/main.rs) dùng một CLI, ví dụ `cargo run --manifest-path rust/Cargo.toml -p wms-smoke -- parity`. Chọn đúng server và tài khoản thử, xem [điều kiện và tác động](rust/wms-server/AGENTS.md) trước khi chạy.

## Mốc kiểm chứng

Server tới 0044 (60 bảng nghiệp vụ + ledger = 61). Manager có ledger riêng.
Danh mục workspace **716 registered tests** (wms-server 206, wms-core 189, wms-desktop 158,
wms-sync 36, wms-manager 34, wms-contract 27, wms-api 28, wms-file 17, wms-storage 14, wms-smoke 4, wms-ui 3).
Số đếm dùng `cargo test -- --list`, gồm một smoke đồng bộ mặc định bị bỏ qua; đây không phải số test đã chạy.
Ngày 13/12/2026, lượt workspace đầy đủ gần nhất đạt 710 test trên PostgreSQL thử biệt lập và smoke chạy riêng đã đạt.
Bản thử giao diện đồng bộ và xem trước Excel đạt 185 test chọn lọc (158 Desktop, 27 API). Hai hồ sơ WebView2
trên cùng máy kiểm thử luồng lưu ngoại tuyến, chờ máy chủ xác nhận và thao tác bàn phím ở bảng xem trước.
Chưa chạy lại toàn workspace hoặc xác nhận chọn và gửi tệp qua hộp thoại Windows.

Khi đổi schema hoặc số test, cập nhật mốc ở đây, [README.md](README.md) và [README.vi.md](README.vi.md) trong cùng commit.
Khi đổi endpoint, cập nhật bảng API §6 từ OpenAPI của chính bản build và chạy `scripts/verify-api.py`.
