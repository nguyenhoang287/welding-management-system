# AGENTS.md — WMS (đọc trước khi sửa)

WMS quản lý dự án hàn cho kỹ sư/QC: welder, chứng chỉ, dự án, WPS, NDT, vật liệu, ITP, HSE.
PostgreSQL, **desktop-first**: client Dioxus, server API Axum và manager đều là **Rust**.

Từ 01/12/2026 repo là **Rust-only**. Sau P5 cutover, toàn bộ mã C#/.NET đã bị xoá theo lệnh riêng:
`src/`, `tests/` .NET, `archive/dotnet-20261130/`, `dist/server`, `dist/desktop` và các script
build/restore .NET không còn tồn tại. Git history local là bản cuối; đừng tự restore. Tài liệu cũ
còn nhắc .NET chỉ là hồ sơ lịch sử — khi lệch code, tin working tree/executable. Xem
`docs/dotnet-removed.md`.

Rust là **production write owner**, bật bằng `WMS_ENABLE_WRITES=true` và danh sách module rõ ràng
trong `WMS_WRITE_MODULES`. Một entity chỉ có MỘT write owner tại một thời điểm. Mọi ghi production
đi qua Rust, idempotent và có audit.

Baseline 01/12/2026: commit local, **không push** trừ khi được yêu cầu.
`.agents/` là metadata agent — không đọc như tài liệu dự án.

## Bố cục & sở hữu

```
rust/               11 crate: contract · core · file · api · sync · storage · ui ·
                    desktop · server · manager · smoke
db/migrations       SQL server, ledger `schema_migration`, tới 0041 (65 bảng nghiệp vụ + ledger = 66)
db/migrations-admin ledger RIÊNG `admin_schema_migration`: 0001 admin_*, 0002 manager backup_history
docs/               api-contract · admin-panel · desktop-sync-plan · rust-cutover-matrix ·
                    p5-cutover · p5-manager-parity · dotnet-removed (các plan cũ = lịch sử)
```

## Lệnh (chạy đúng)

Luôn giới hạn RAM 4–6 GB: `-j 2` / `CARGO_BUILD_JOBS=2`, không chạy nhiều cargo cùng lúc.
Dùng `CARGO_TARGET_DIR` ngoài repo và xoá sau gate.

```powershell
$env:CARGO_TARGET_DIR="C:/Users/NguyenHoang287/AppData/Local/Temp/opencode/wms-cargo-target"
$env:CARGO_BUILD_JOBS="2"
$env:WMS_TEST_CONNECTION="Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo deny --manifest-path rust/Cargo.toml --config deny.toml check   # advisory/license/source gate
cargo test --manifest-path rust/Cargo.toml --workspace -j 2
cargo test --manifest-path rust/Cargo.toml -p wms-server --test users_contract  # một file test
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/verify-rust.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/build-rust-release.ps1 -Configuration Release
python scripts/verify-api.py http://127.0.0.1:5233                                    # mọi operation trong openapi
python scripts/check-baseline.py                                                      # docs khớp migration/bảng/test
python scripts/verify-qc-data-control.py                                              # cần WMS_PASSWORD: export/import 104 cột + orphan queue
python scripts/seed-data-control-sample.py SAMPLE-20261130                            # GHI dữ liệu mẫu Data Control (idempotent)
#   (server Rust phục vụ GET /openapi/v1.json — catalogue CHỈ gồm route instance đang mount,
#    nên nó thu hẹp theo WMS_WRITE_MODULES. Metadata lấy từ golden .NET, danh sách route
#    parse từ routes.rs lúc build ⇒ catalogue không bao giờ lệch router.)

# smoke (cần API thật; một số GHI dữ liệu)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-cross-auth-smoke
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-idempotency-smoke
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-qc-smoke              # GHI QC
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-qc-import-smoke       # multipart, không ghi
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-data-control-import-smoke  # export/import 104 cột, dry-run, không ghi
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-register-smoke        # GHI welder qua outbox
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-register-write-smoke  # GHI register + 409
```

Gate Rust: `fmt --check → check → clippy -D warnings → test (+ smoke)` — CI
(`.github/workflows/ci.yml`) là Rust-only, tự initdb PostgreSQL 17 native, chạy `--migrate` trên
cluster rỗng TRƯỚC khi test (chạy lần hai phải ra "already up to date" để chứng minh ledger
idempotent), fail nếu probe DB bị skip, upload `wms-rust-win-x64`. Mọi script launch
server/desktop/test phải ẩn cửa sổ (`CreateNoWindow`/`WindowStyle Hidden`) — console nháy đã bị
phàn nàn. Không cần .NET SDK.

Gate gần nhất (10/12/2026): workspace **715 PASS / 0 fail** (wms-server 203, wms-core 187,
wms-desktop 144, wms-manager 54, wms-sync 36, wms-contract 26, wms-api 22, wms-file 16,
wms-storage 13, wms-smoke 11, wms-ui 3), fmt/check/clippy/deny PASS; smoke
`wms-qc-smoke`, `wms-qc-import-smoke`, `wms-data-control-import-smoke` PASS ngày 05/12/2026;
`verify-api.py` (110 path / 149 operation) PASS ngày 10/12/2026. Cập nhật SỐ LIỆU test ở cả
README và AGENTS.md khi thay đổi.

## Dev stack & biến môi trường

- Cổng: API Rust `5233`, PostgreSQL `5433`. PGDATA `D:/pgdata-wms` (`wms/wms`, DB `wms`);
  cluster `5432` là bản copy CŨ, **không dùng**. .NET 5232 và panel 5240 đã dừng vĩnh viễn.
- Rust: `WMS_DATABASE_URL` (thiếu = startup error; chỉ có default dev khi `WMS_ENVIRONMENT`/
  `ASPNETCORE_ENVIRONMENT=Development`), `WMS_BIND` (mặc định `127.0.0.1:5233`),
  `WMS_MIGRATIONS_DIR` (mặc định `db/migrations`), `WMS_ENABLE_WRITES`, `WMS_WRITE_MODULES`,
  `WMS_ENABLE_EXPORT_LOGGING`, `WMS_FILE_ROOT` (thư mục lưu file WPS content-addressed; thiếu = route file trả 503), `WMS_SHUTDOWN_FILE` (server poll file này để drain; manager tự đặt
  khi start và ghi khi stop). Port 5432 trong URL chỉ là warning lúc boot.
- Guardrail DB: `WMS_DB_STATEMENT_TIMEOUT_MS` (mặc định 60000), `WMS_DB_LOCK_TIMEOUT_MS`
  (5000), `WMS_DB_IDLE_IN_TRANSACTION_TIMEOUT_MS` (60000); `0` tắt riêng một giới hạn.
- Mỗi response mang `X-Request-Id` (echo id hợp lệ, sinh UUID nếu không) và access log ghi
  method/path/status/elapsed_ms/user_id/org_id; `/healthz` + `/readyz` không log để khỏi nhiễu.
- Smoke xác thực cần `WMS_PASSWORD`; mật khẩu chỉ qua env, không source file/package. Tài khoản
  `wms-live-check*` sau verify phải `is_active=false` + xoá `auth_session`.
- `dist/rust/` là nơi đóng gói release. `dist/rust/manager` cần rebuild sau mỗi sửa UI manager.
  Dữ liệu mẫu live: `SAMPLE-20261130`.

## Write gate

- `WMS_ENABLE_WRITES` là cầu dao tổng: chỉ `true|1|yes` bật; thiếu/sai = read-only và route ghi vẫn
  vắng khỏi router. `WMS_WRITE_MODULES` (csv) chọn module: `materials·production·registers·
  workforce·projects·accounts·tasks·notifications·attachments·qc·wps`; **rỗng = tất cả**; tên lạ bị bỏ
  qua (fail closed).
- Mỗi slice phải có parity trước → thử ghi trên DB clone (replay, idempotency, audit,
  409/422/403/404) → flag riêng mặc định off → rollback = tắt flag. Mọi slice xong cập nhật
  `docs/rust-cutover-matrix.md` **trong cùng commit**.
- Auth là slice nhạy cảm: sign-in/refresh/logout phải xong trước user CRUD. QC là slice cuối
  (maker-checker, snapshot).
- `wms-manager` từ chối production restore/live DB swap có chủ đích — đừng "sửa" cái đó.

## Ranh giới kiến trúc (bắt buộc giữ)

- **`wms-core` là nơi duy nhất chứa luật thuần** (hàm thuần + test), không IO/framework. Server và
  manager cùng đọc một luật. Không thêm dependency framework vào `wms-core`.
- Phân quyền dự án: mọi endpoint project-scoped đi qua `EnsureCanAccess` (thành viên) và
  `EnsurePermission` (quyền lẻ, cache scopes 1 lần/request); luật là hàm thuần trong `wms-core`.
- **Catalogue quyền là CODE**; bảng chỉ là bản gán, key lạ không bao giờ trao quyền. Thêm key =
  sửa catalogue trong `wms-core`, catalogue manager và seed migration (0008 gán `production.*`).
- Hai kho tài khoản không trộn: `app_user` + `auth_session` (app) và `admin_user` + `admin_session`
  (manager). Guard: không tự tắt chính mình; SuperAdmin cuối còn active không bị tắt/hạ.
- **Org fence**: lookup `code + org_id + deleted_at IS NULL` trước permission gate. Khác org /
  missing / deleted → **404**; cùng org nhưng thiếu membership/quyền → **403**. `project_member`
  lệch org phải bỏ (`pm.org_id = p.org_id`); change feed cũng cần `p.org_id = caller.OrgId`.
- **QC Data Control**: các endpoint `/api/v1/projects/{code}/qc/*` là evidence append-only, natural
  key `(project_id, weld_map_drawing_no, joint_no)`. Write là fact, idempotent user-scope; trùng
  `reportNo`/repair hoặc vi phạm luật → **422**, KHÔNG 409. Maker-checker chặn self-release hold.
  Job approval snapshot bất biến; qualification thiếu dữ liệu → `NotJudged`, không suy ra `Eligible`.
  Yêu cầu %NDT là bảng số `joint_ndt_requirement` (trigger `0039` chiếu từ `weld_map_row`; `1`=100%);
  mọi rule đọc qua `wms_core::quality::required_methods`. `LAM` = UT lamination check: `%LAM > 0`
  đóng bằng UT `Accept` **và** `report_document` kind `Lamination` có `reportNo` (thiếu ⇒ Error Info
  `Missing lamination report`); `laminationRequestNo/Date`, `laminationResult` chưa có nguồn.
  `GET /qc/orphan-joints` chỉ đọc, không tạo joint giả.
- **Pipeline hàn**: 7 bước `Cutting→Dimension (Dim Before Welding)→FitUp→Welding→Visual→NDT→
  DimensionAfterWelding (Dim After Welding)` append-only trong `joint_stage_event`, neo weld-map
  (`weld_map_drawing_no` + `joint_no`). **Bàn giao hai phe**: `Submitted` = Construction gửi
  (`production.submit`), `Passed/Failed` = QC chấm (`production.judge`); `production.edit` là reserved.
  ACC mới chuyển bước; REJ về bước trước (`rework_target`), riêng Visual giữ Visual. `Welding` tự
  sang `Visual` khi gửi. Trạng thái + người giữ suy dẫn bằng `wms_core::derive_flow`; UI optimistic
  dùng CHÍNH luật đó. Report 3 format tiếng Việt (7 cột bước).
- **Sync/outbox**: mọi write desktop đi qua outbox → `drain_outbox`, không gọi create trực tiếp.
  Cache invalidation ở `wms_sync::cache_keys`: thêm collection/endpoint mới phải thêm nhánh
  `invalidate_for`. Prefix LIKE có ESCAPE — mã dự án chứa `%`/`_` không được nới rộng phạm vi xoá.
- **WPS**: `wps_document` (mã WPS) → `wps_revision` (mỗi bản là tài liệu đầy đủ) → `wps_file`; mỗi đầu mục tối đa MỘT bản `Approved`, duyệt bản mới tự chuyển bản cũ sang `Obsolete` trong cùng transaction; bản `Approved` bất biến (sửa = clone sang Draft mới). `joint.wps_revision_id` là liên kết duy nhất tới mối hàn; `wps_needs_review` là hàng đợi rà soát. File bytes content-addressed dưới `WMS_FILE_ROOT`.
- Dashboard `GET /api/v1/projects/{code}/dashboard` (`production.view`) chỉ đọc, suy dẫn mỗi lần;
  `certificate`/`task` không có project_id → tile company-wide, ghi rõ trong UI. Phải xoá prefix
  dashboard trong mọi invalidate cache.
- ProjectGate: sau login, shell chỉ hiện khi có dự án được chọn; nút "Enter project" gọi
  `ProjectState.SelectAsync` (giữ deep-link). Đổi dự án = sign-out rồi login lại;
  `InitializeAsync` KHÔNG auto-select.

## Bẫy đã đóng (giữ làm guard)

- Drain 10 giây chỉ bắt đầu SAU khi có shutdown signal; không bọc toàn bộ serve future trong
  `timeout` (từng làm server healthy tự thoát sau 10 giây). Manager chờ 15 giây rồi mới force-kill.
- Readiness có 3 nhãn `Ready` / `Ready with warning` / `Not ready`; `NotJudged` chỉ thuộc QC.
- QC `coveragePercent` giữ `Decimal` scale 2 (`NUMERIC(6,2)`) → JSON `100.00` ổn định; không qua `f64`.
- Route có 2 path id dùng `NumericIdPair`; audit snapshot dùng `before_doc`/`after_doc`, diff-only,
  password null. Welder certificate filter phân biệt "không có status" với "status lạ".
- Idempotency-Key phủ MỌI verb ghi; `Lookup` so cả `scope` (method+path) lẫn `request_hash`; replay
  gửi ĐÚNG bytes đã lưu, serialize lại đổi hash → `409 idempotency_key_reuse`.
- Cache chỉ fallback khi lỗi ĐƯỜNG TRUYỀN; 403/404/500 là câu trả lời thật. `CacheKeys.For`
  (path+query sorted) phải khớp `InvalidateFor` (prefix). Entry hỏng chặn các entry sau trên cùng
  `resource_key` — đọc trạng thái chặn từ KHO mỗi lượt gửi.
- `updated_at = now()` lúc BẮT ĐẦU transaction ⇒ cursor lùi 2 phút; đừng dùng `updated_at` lớn nhất.
  Sign-out xoá cả cache + hàng chờ.
- Import: parser thuần trong `wms-core`, all-or-nothing, `rowErrors` theo `SourceRow` (header = dòng 1),
  multi-row VALUES chunk 200 trong một transaction. UPDATE chỉ đụng cột file MANG; cột thiếu =
  warning. UPSERT Material `(project, heat_no)`, Drawing `(project, number, revision)`, Certificate
  `(welder_id, code)`, JointStage append-only + once-guard. `DO UPDATE SET` phải qualified tên cột.
  Số thập phân dùng dấu CHẤM. Issuer cert unique toàn công ty (`idx_cert_issuer`) — pre-check.
  Import/export online-only; route `:verb` để đường tuyệt đối trên `app`.
- **Grid Excel-style**: text đang gõ nằm ở signal `draft`, KHÔNG ở `ActiveCell`; `<input>` của ô
  đang chọn do `grid::ActiveCellInput` render (chỉ component đó đọc `draft`). Gõ phím vì thế không
  dựng lại cả bảng 200×104×2 ô. Bẫy: mọi chỗ RA QUYẾT ĐỊNH (keydown, blur, click-to-edit) phải gọi
  `grid::fold_draft` trước khi đọc `cell.draft`, nếu không `cell.dirty()` trả false và mất chỉnh sửa.
  Luật thuần nằm ở `grid::fold_typed` (có test); thêm nơi đọc `active` mới ⇒ phải fold ở đó.
- **Cửa sổ phụ (multi-window)**: mỗi cửa sổ là một `VirtualDom` riêng nhưng CẢ process chỉ có
  một outbox và một bộ service dùng chung. Kênh sự kiện giữa các cửa sổ phải là static của
  process (`OnceLock<broadcast>`): tạo kênh trong thân component thì mỗi render là kênh mới và
  receiver cũ mất. `new_window` phải await trong task đã spawn (WebView2 không cho tái nhập).
  Màn nhận sự kiện remount bằng danh sách MỘT phần tử có `key` (key trên node lẻ không có tác dụng).
- **Icon desktop**: chỉ lấy từ catalogue `wms-ui` (`Icon { name }`, tên lạ render rỗng);
  nút icon-only cần `aria-label` + `title`, dùng cho control ở hàng actions đầu trang
  (Refresh, Columns, pop-out, Import/Export) và mọi nút trong `.head-actions` cùng chiều cao 32px.

## Manager / migration (vẫn là production)

- Comment code tiếng Anh giải thích WHY; comment SQL migration tiếng Việt. Repository SQL thuần,
  bind tham số, đọc theo TÊN cột; UTC timestamptz, ngày DateOnly. Migration: không `BEGIN/COMMIT`,
  có `IF NOT EXISTS`, id sortable; **file đã chạy là hồ sơ lịch sử — thêm migration mới**.
- Stop server: manager ghi `server.shutdown`, chờ tối đa 15 giây cho server drain (server tự
  giới hạn 10 giây) + đóng pool; hết hạn mới fallback `TerminateProcess`. Audit `server.stop`
  ghi `graceful=true|false`.
- `wms-manager`: session CLI/UI trong Windows Credential Manager (target
  `WMS.Manager.Session.<sha256(data_dir\0backend)>`, không session.json); UI "Remember" dùng
  `CRED_PERSIST_SESSION`; `--print-token` chỉ headless. `PgAdminStore` giữ tokio runtime trong
  `Mutex<Option<Runtime>>`, Drop trên thread ngoài async context. Backend PostgreSQL chọn bằng
  `--postgres-url`/`WMS_MANAGER_DATABASE_URL`; thiếu → SQLite (`admin.db`). `wms-manager config`
  phải khai `--pgdata` và `--db-host/--db-port/--db-username/--db-name`.

## Đọc tài liệu trước khi sửa vùng nhạy cảm

- Làm màn mới / sửa giao diện desktop: `docs/desktop-ui-rules.md` (control của app, bảng,
  lưới lớn, lớp nổi, chữ, cổng kiểm trước khi giao).
- API/endpoint: `docs/api-contract.md` (thêm endpoint ⇒ sửa bảng tổng hợp §6 và bảng trạng thái
  "Đã phục vụ / Contract-only" NGAY TRONG CÙNG COMMIT; số liệu phải đo được bằng
  `verify-api.py`, không ước lượng); QC §3.3b + §1.7; dashboard §3.10 + D21.
- Phân quyền: `docs/admin-panel.md` + `db/migrations/0006_project_roles.sql`.
- Sync/cache/change feed: `docs/desktop-sync-plan.md` + `docs/api-contract.md` §1.7, §5.1, §5.4.
- Trạng thái cutover/route: `docs/rust-cutover-matrix.md`; bằng chứng: `docs/p5-cutover.md`,
  `docs/p5-manager-parity.md`; lịch sử C#: `docs/dotnet-removed.md`.
