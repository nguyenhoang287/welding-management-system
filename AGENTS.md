# AGENTS.md — WMS (đọc trước khi sửa)

WMS quản lý dự án hàn cho kỹ sư/QC: welder, chứng chỉ, dự án, WPS, NDT, vật liệu, ITP, HSE.
.NET 10 + PostgreSQL, **desktop-first**: client production là WPF + Blazor WebView; từ 24/11/2026
chuyển dần sang Rust/Dioxus Desktop. Browser/PWA đã archive ở `legacy/` — không build lại làm
deliverable. `WMS.Admin` là panel quản trị chạy riêng trên máy chủ (từ 25/10/2026).

**Hướng migrate là C# → Rust (strangler), không ngược lại.** .NET vẫn là **production write owner**;
Rust server mặc định chỉ đọc, ghi chỉ khi bật flag. Chưa có production cutover, chưa xoá C#.
Shadow = đọc/no-commit; thử ghi chỉ trên DB clone; một entity chỉ có MỘT write owner tại một thời điểm.
Khi docs lệch code, tin working tree/executable — nhiều tài liệu cũ nói "Materials là pilot write
duy nhất" nhưng `rust/wms-server/src/routes.rs` mount nhiều nhóm write hơn.

Baseline 30/11/2026: `main` tại `2d158f3`; commit local, **không push** trừ khi được yêu cầu.
`.zcode/` và `.agents/` là metadata agent — không đọc như tài liệu dự án, không commit ý nghĩa.

## Bố cục & sở hữu

```
src/WMS.Domain      luật thuần, KHÔNG IO / project reference — test DependencyDirectionTests chặn
src/WMS.Application contract record/DTO dùng chung server ↔ client
src/WMS.Server      ASP.NET Core minimal API, owner dữ liệu, nhúng migration SQL
src/WMS.Web.UI      UI dùng chung; Services/Sync/ = outbox + read cache + change feed (chỉ desktop dùng)
src/WMS.Desktop     WPF + BlazorWebView — client production hiện tại
src/WMS.Admin       panel Blazor Server cổng 5240; KHÔNG được reference WMS.Server
rust/               11 crate: contract · core · file · api · sync · storage · ui ·
                    desktop · server · manager · smoke
db/migrations       SQL server, ledger `schema_migration`, tới 0021 (56 bảng)
db/migrations-admin ledger RIÊNG `admin_schema_migration`: 0001 admin_*, 0002 manager backup_history
tests/              Domain (668) · Server (323, cần DB) · Admin (108) · Web.UI (91)
docs/               api-contract · admin-panel · desktop-sync-plan · desktop-plan ·
                    rust-desktop-server-plan · rust-cutover-matrix ·
                    plans/remaining-csharp-to-rust-incremental
```

## Lệnh (chạy đúng)

```powershell
dotnet build WMS.sln                                   # baseline xanh: 0 warning / 0 error
dotnet test tests/WMS.Domain.Tests                     # 668, không cần DB
dotnet test tests/WMS.Admin.Tests                      # 108, không cần DB
dotnet test tests/WMS.Web.UI.Tests                     # 91, không cần DB
$env:WMS_TEST_CONNECTION="Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"
dotnet test tests/WMS.Server.Tests                     # 323 khi có DB; thiếu env → skip ở discovery
dotnet test tests/WMS.Domain.Tests --filter FullyQualifiedName~SomeRule   # một test/lớp

cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace
cargo test --manifest-path rust/Cargo.toml -p wms-server --test users_contract   # một file test
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/verify-rust.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/build-rust-release.ps1 -Configuration Release
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/dev-fast.ps1          # build+test+server+desktop .NET
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-server.ps1      # dist\server\ (rollback .NET)
python scripts/verify-api.py                                                     # mọi operation trong openapi

# smoke (cần API thật; một số GHI dữ liệu — xem bên dưới)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-shadow-smoke          # JSON .NET ↔ Rust
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-cross-auth-smoke      # login/refresh 2 chiều
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-idempotency-smoke
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-qc-smoke              # GHI QC
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-qc-import-smoke       # multipart, không ghi
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-register-smoke        # GHI welder qua outbox
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-register-write-smoke  # GHI register + 409
```

Gate Rust: `fmt --check → check → clippy -D warnings → test (+ smoke)` — CI
(`.github/workflows/ci.yml`) là **Rust-only**, tự initdb PostgreSQL 17 native, fail nếu probe DB bị
skip, upload `wms-rust-win-x64`. Dùng `CARGO_TARGET_DIR` ngoài repo và xoá sau gate.
Mọi script launch server/desktop/test phải ẩn cửa sổ (`CreateNoWindow`/`WindowStyle Hidden`) —
console nháy đã bị phàn nàn. Cần .NET 10 SDK tại `%LOCALAPPDATA%\Microsoft\dotnet` + Rust toolchain.

## Dev stack & biến môi trường

- Cổng: API .NET `5232`, API Rust `5233`, panel `5240`, PostgreSQL `5433`. PGDATA `D:/pgdata-wms`
  (`wms/wms`, DB `wms`); cluster `5432` là bản copy CŨ, **không dùng**.
- .NET exe chạy từ repo root KHÔNG tự đọc `appsettings.Development.json`: set
  `ConnectionStrings__wms=...Port=5433...` + `ASPNETCORE_ENVIRONMENT=Development`, nếu không rơi về
  5432 và trả 503. Server exe không đọc launchSettings — cổng lấy từ `Urls` trong appsettings.
- Rust: `WMS_DATABASE_URL` (thiếu = startup error; chỉ có default dev khi `WMS_ENVIRONMENT`/
  `ASPNETCORE_ENVIRONMENT=Development`), `WMS_BIND` (mặc định `127.0.0.1:5233`),
  `WMS_MIGRATIONS_DIR` (mặc định `db/migrations`; khi parity trỏ tới `D:/MyProject/.../db/migrations`),
  `WMS_ENABLE_WRITES`, `WMS_WRITE_MODULES`, `WMS_ENABLE_EXPORT_LOGGING`. Port 5432 trong URL chỉ là
  warning lúc boot, không phải lỗi.
- Smoke xác thực cần `WMS_PASSWORD`; mật khẩu chỉ qua env, không source file/package. Tài khoản
  `wms-live-check*` sau verify phải `is_active=false` + xoá `auth_session`.
- `dist/rust/wms-server-Release.zip` là package cũ 28/11, thiếu route workforce — parity phải build
  `wms-server` từ working tree. `dist\server`, `dist\desktop` là rollback .NET; build Rust không được
  ghi đè. Dữ liệu mẫu live: `SAMPLE-20261130`.
- Gate gần nhất: full workspace **550 PASS / 0 fail** (`wms-server` 165, manager 46, desktop 85),
  fmt/clippy PASS; `wms-shadow-smoke` **30/30**, cross-auth + QC smoke PASS trên cùng DB 5433.
  Chưa có production cutover; manager live parity và byte-level PDF/DOCX so với file .NET còn thiếu.

## Strangler / write gate (đọc trước khi mở write Rust)

- `WMS_ENABLE_WRITES` là cầu dao tổng: chỉ `true|1|yes` bật; thiếu/sai = read-only và route ghi vẫn
  vắng khỏi router. `WMS_WRITE_MODULES` (csv) chọn module: `materials·production·registers·
  workforce·projects·accounts·tasks·notifications·attachments·qc`; **rỗng = tất cả** để tương thích
  deployment cũ; tên lạ bị bỏ qua (fail closed).
- Mỗi slice phải có: parity JSON/status/error trước → thử ghi trên DB clone (replay, idempotency,
  audit, 409/422/403/404) → flag riêng mặc định off → rollback = tắt flag (không cần restore DB).
  Thiếu parity hoặc write-test thì không được bật dù code đã xong. Mọi slice xong cập nhật
  `docs/rust-cutover-matrix.md` **trong cùng commit**.
- Auth là slice nhạy cảm: session do .NET phát nhưng user do Rust sửa = split-brain; phải làm
  sign-in/refresh/logout (P2-S6a) trước user CRUD (P2-S6b). QC là slice cuối (maker-checker, snapshot).
- Xoá C# là P5-S3, **cần lệnh riêng** — không archive `src/` hay `legacy/` chỉ vì shadow xanh.
- `wms-manager` từ chối production restore/live DB swap có chủ đích — đừng "sửa" cái đó.

## Ranh giới kiến trúc (bắt buộc giữ)

- **WMS.Domain thuần tuyệt đối** — luật mới là hàm thuần + test; server và panel cùng đọc một luật.
  Rust tương đương là `wms-core`, được parity test theo Domain. Không thêm dependency vào Domain.
- Phân quyền dự án: mọi endpoint project-scoped đi qua `ProjectsService.EnsureCanAccess` (thành
  viên) và `EnsurePermission` (quyền lẻ, `ProjectPermissionGate` scoped cache 1 lần/request); luật là
  `WMS.Domain.Security.ProjectPermissions.Allowed` (thuần, đã test).
- **Catalogue quyền là CODE** (`ProjectPermissions`, `WMS.Admin.Security.PanelPermission`); bảng chỉ
  là bản gán, key lạ không bao giờ trao quyền. Thêm key = sửa 3 nơi: Domain, `ProjectPermGroups`
  (panel), seed migration (0008 gán `production.*`).
- Hai kho tài khoản không trộn: `app_user` + `auth_session` (app) và `admin_user` + `admin_session`
  (panel). Guard: không tự tắt chính mình; SuperAdmin cuối còn active không bị tắt/hạ.
- **Org fence**: lookup `code + org_id + deleted_at IS NULL` trước permission gate. Khác org /
  missing / deleted → **404**; cùng org nhưng thiếu membership/quyền → **403**. `project_member`
  lệch org phải bỏ (`pm.org_id = p.org_id`); SQL change feed cũng cần `p.org_id = caller.OrgId` —
  `code` là duy nhất toàn hệ thống nên chỉ `WHERE code` trả dự án của org khác.
- **QC Data Control**: 18 endpoint `/api/v1/projects/{code}/qc/*` là evidence append-only, natural
  key `(project_id, weld_map_drawing_no, joint_no)`, KHÔNG phải pipeline thứ hai. Write là fact,
  idempotent user-scope; trùng `reportNo`/repair hoặc vi phạm luật → **422** (`unique_violation` /
  `rejected_by_rule`), KHÔNG 409. `quality.view/edit/approve`; maker-checker chặn self-release hold.
  Job approval snapshot bất biến; qualification thiếu dữ liệu → `NotJudged`, không suy ra `Eligible`.
- **Pipeline hàn**: 6 bước `Cutting→Dimension→FitUp→Welding→Visual→NDT` append-only trong
  `joint_stage_event`, neo weld-map (`weld_map_drawing_no` + `joint_no`, KHÔNG phải row id). Trạng
  thái hiện tại được suy dẫn bởi `JointStageRules`; UI optimistic dùng CHÍNH luật đó. Report 3 format
  gom nội dung ở `JointProductionReportBuilder`, tiếng Việt.
- **Sync/outbox**: mọi write desktop đi qua `SyncService`, mọi đọc qua `ApiClient.GetAsync` (fallback
  cache). Rust làm sau: `PendingQcWrite`/`PendingWelderWrite` → outbox → `drain_outbox`, không gọi
  create trực tiếp. Cache invalidation ở `wms_sync::cache_keys` (port của `CacheKeys.cs`): thêm
  collection/endpoint mới phải thêm nhánh `invalidate_for`, nếu không màn hình phục vụ lại dữ liệu cũ.
  Prefix LIKE có ESCAPE — mã dự án chứa `%`/`_` không được nới rộng phạm vi xoá.
- Dashboard `GET /api/v1/projects/{code}/dashboard` (`production.view`) chỉ đọc, suy dẫn mỗi lần;
  joint map qua `JointProductionMapping`; `certificate`/`task` không có project_id → tile là
  company-wide, ghi rõ trong UI. Phải xoá prefix dashboard trong mọi `CacheKeys.InvalidateFor`.
- ProjectGate: sau login, shell chỉ hiện khi có dự án được chọn; bấm hàng trong gate chưa đủ — nút
  "Enter project" gọi `ProjectState.SelectAsync` (giữ deep-link, không NavigateTo). Đổi dự án =
  sign-out rồi login lại; `InitializeAsync` KHÔNG auto-select.

## Bẫy parity .NET ↔ Rust

- Readiness Rust phải có 3 nhãn `Ready` / `Ready with warning` / `Not ready`; `NotJudged` chỉ thuộc
  QC qualification. `wms-shadow-smoke` normalize `lastUsedAt` (hai server cùng update `auth_session`);
  field dữ liệu khác so nguyên vẹn. Với changes, bỏ `serverTime`/`nextCursor` khi so; byte parity
  cursor có unit test riêng.
- QC `coveragePercent` giữ `Decimal` scale 2 (`NUMERIC(6,2)`) để JSON là `100.00` như .NET — không
  đi qua `f64` (`rust_decimal` + `serde-with-arbitrary-precision`). Request vẫn nhận số.
- Route có 2 path id dùng extractor `NumericIdPair`; audit snapshot dùng `before_doc`/`after_doc`,
  shape diff-only, password null. Welder certificate filter phân biệt "không có status" với "status lạ".
- Cluster dev collation `C`: `citext` chỉ fold ASCII — đừng đòi Unicode case-fold cho dấu tiếng Việt
  khi test parity. Đọc citext qua Npgsql cần `EnableUnmappedTypes()` (đã bật).
- NpgsqlParameter PHẢI có `ParameterName`; placeholder không tên bị đọc thành toán tử `@` lên citext
  (`42883`). `IdempotencyMiddleware` bọc Response.Body — mọi path exception phải Dispose capture
  trước khi rethrow, nếu không client nhận status đúng nhưng body rỗng.
- Idempotency-Key phủ MỌI verb ghi; `Lookup` so cả `scope` (method+path) lẫn `request_hash`. Replay
  gửi ĐÚNG bytes đã lưu (`SendStoredAsync`) — serialize lại đổi hash → `409 idempotency_key_reuse`.
- Cache chỉ fallback khi lỗi ĐƯỜNG TRUYỀN; 403/404/500 là câu trả lời thật, không được phục vụ bản cũ.
  `CacheKeys.For` (path+query sorted) phải khớp `CacheKeys.InvalidateFor` (prefix); ghi qua địa chỉ
  toàn cục phải truyền `projectCode` xuống. Entry hỏng chặn các entry sau trên cùng `resource_key` —
  đọc trạng thái chặn từ KHO mỗi lượt gửi.
- `updated_at = now()` lúc BẮT ĐẦU transaction ⇒ cursor lùi 2 phút (`ChangeCursorOverlap`); đừng dùng
  `updated_at` lớn nhất. Sign-out xoá cả cache + hàng chờ (`ClearForSignOutAsync`).
- Import: parser thuần ở Domain, all-or-nothing, `rowErrors` theo `SourceRow` (header = dòng 1),
  multi-row VALUES chunk 200 trong một transaction. Prescriptive: UPDATE chỉ đụng cột file MANG
  (`PresentFields`); cột thiếu = warning, không xoá; `extra_json` gộp theo khóa. UPSERT Material
  `(project, heat_no)`, Drawing `(project, number, revision)` (Revision bắt buộc), Certificate
  `(welder_id, code)` soi map, JointStage append-only + once-guard. `DO UPDATE SET` phải qualified
  tên cột (nếu không 42702 ambiguous). Số thập phân dùng dấu CHẤM. Issuer cert unique toàn công ty
  (`idx_cert_issuer`) — pre-check để không 500 giữa transaction. `PostFileAsync` đi qua SendAsync
  chung (idempotency cho mọi import, refresh-retry 401, invalidate cache sau import); import/export
  online-only. Route `:verb` phải để đường tuyệt đối trên `app`, không phải group prefix.

## Bẫy panel / desktop / UI (vẫn là production)

- Comment code tiếng Anh giải thích WHY; comment SQL migration tiếng Việt. Repository SQL thuần qua
  `Db`/`AdminDb`, method đồng bộ, bind tham số, đọc theo TÊN cột; UTC timestamptz, ngày DateOnly.
  Migration: không `BEGIN/COMMIT`, có `IF NOT EXISTS`, id sortable; **file đã chạy là hồ sơ lịch sử —
  sửa sẽ bị checksum từ chối, thêm migration mới**. Package quản lý tập trung qua `Directory.Packages.props`.
- Blazor: không `.Result`/`.GetAwaiter().GetResult()` trong `OnInitializedAsync` prerender (deadlock
  im lặng); không thêm `<AntiforgeryToken />` vào EditForm có `FormName` (400 trắng); trang HTML
  panel cần `Cache-Control: no-store`; antiforgery SameSite=Lax; `@bind:event="oninput"` nếu cần
  commit từng keystroke (`@bind` thường commit ở `onchange`); `@inject XxxSvc` không trùng tên class
  (CS0542). Data Protection keys persist tại `data-protection-keys/` với app name `WMS.Admin.v2`.
- Panel: `ContentRootPath = AppContext.BaseDirectory` (giữ); exe bin Production không resolve static
  web assets (chạy Development hoặc publish); WinExe ghi `logs\panel.log`, `--headless` chạy không cửa
  sổ; `/setup` khóa khi đã có admin; "ghi nhớ đăng nhập" = phiên 30 ngày, **không lưu mật khẩu**.
- Bật/tắt server: PID nằm ở `admin_state`, boot `ClearIfStale`; chỉ `taskkill /PID x /T /F` được tiến
  trình panel đã bật; PostgreSQL điều khiển bằng `sc.exe` cần Administrator — báo lỗi thiếu quyền.
- Desktop: DPI awareness khai trong `app.manifest` (`dpiAwareness` 2016, PerMonitorV2), không set
  bằng code; WPF tự kẹp V1 cho cửa sổ — đừng đuổi con số 3. Dò WebView2 qua
  `GetAvailableBrowserVersionString()`, không dò HKLM (runtime cài per-user); hook `ProcessFailed`
  để log crash. Lưu placement: `RestoreBounds` là NaN khi mở thẳng maximized và ~-32000 khi minimized
  — chỉ tin shape hữu hạn nằm trong virtual screen, catch `JsonException` khi ghi file.
- Rail sidebar: ẩn nhãn bằng `display:none` (không `opacity:0`); nhãn nhóm `font-size:0`, không chỉ
  `color:transparent` (vẫn chiếm min-content → thanh cuộn ngang); logo `.brand` là nút thu gọn duy
  nhất; rules rail phải trả lại trong drawer; `.chip` là class toàn cục có `::before` — dùng tên
  riêng cho pill; số stat không tô màu theo trạng thái. `MinWidth=360 MinHeight=480` — đừng hạ.
- `wms-manager`: session CLI/UI trong Windows Credential Manager (target
  `WMS.Manager.Session.<sha256(data_dir\0backend)>`, không session.json); UI "Remember" dùng
  `CRED_PERSIST_SESSION`; `--print-token` chỉ headless và tắt remember. `PgAdminStore` giữ tokio
  runtime trong `Mutex<Option<Runtime>>`, Drop trên thread ngoài async context. Backend PostgreSQL
  chọn bằng `--postgres-url`/`WMS_MANAGER_DATABASE_URL`; thiếu → SQLite rollback (`admin.db`), UI
  hiển thị rõ. `wms-manager config` phải khai `--pgdata` (guard backup ngoài PGDATA) và
  `--db-host/--db-port/--db-username/--db-name` cho pg_dump/pg_restore/psql.

## Đọc tài liệu trước khi sửa vùng nhạy cảm

- API/endpoint: `docs/api-contract.md` (thêm endpoint ⇒ sửa bảng tổng hợp §6 và dòng "Tổng: N
  endpoint"); QC §3.3b + §1.7; dashboard §3.10 + D21.
- Phân quyền: `docs/admin-panel.md` + `db/migrations/0006_project_roles.sql`.
- Sync/cache/change feed: `docs/desktop-sync-plan.md` + `docs/api-contract.md` §1.7, §5.1, §5.4.
- Trạng thái cutover/route: `docs/rust-cutover-matrix.md`; kế hoạch slice:
  `docs/plans/remaining-csharp-to-rust-incremental.md`. Sửa SỐ LIỆU test ở cả README và AGENTS.md.
