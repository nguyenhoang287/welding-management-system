# AGENTS.md — hướng dẫn cho ZCode agent làm việc trên repo này

WMS (Welding Management System) — hệ thống quản lý dự án hàn multi-user, .NET 10,
PostgreSQL. **Desktop first**: hiện tại WPF + Blazor WebView, hướng chuyển sang
Rust/Dioxus Desktop từ 24/11/2026. Browser/PWA đã bị LOẠI khỏi roadmap (chỉ còn
trong `legacy/`). Từ 2026-10-25 có **WMS.Admin** — panel quản trị chạy trên máy chủ.

## Bố cục

```
src/
  WMS.Domain/        luật nghiệp vụ thuần (48 file) — KHÔNG IO, KHÔNG project reference
  WMS.Application/   contract (record/DTO) dùng chung server ↔ client
  WMS.Server/        API ASP.NET Core minimal, owner dữ liệu, nhúng migrations SQL
  WMS.Web.UI/        thư viện UI dùng chung cho desktop .NET hiện tại;
                     Services/Sync/ = lõi đồng bộ (outbox + cache đọc + change feed)
  WMS.Desktop/       WPF + BlazorWebView (Windows), pack bằng scripts/build-desktop.ps1
  WMS.Admin/         PANEL QUẢN TRỊ (Blazor Server, cổng 5240): bật/tắt server,
                     dashboard, tài khoản admin, phân quyền theo dự án,
                     trang Cấu hình (sửa WmsControl trong UI, ghi appsettings.json)
rust/                workspace Rust 11 crate: wms-contract · wms-core · wms-file ·
                     wms-api · wms-sync · wms-storage · wms-ui (tokens/component
                     chung) · wms-desktop · wms-manager · wms-server · wms-smoke
legacy/web/          browser host cũ đã archive; đừng build/dùng lại làm deliverable
db/
  migrations/        SQL của WMS.Server (ledger: schema_migration) — hiện tới 0021
  migrations-admin/  SQL của panel + wms-manager (ledger RIÊNG:
                     admin_schema_migration) — 0001 admin_*, 0002 manager
                     backup_history
tests/               WMS.Domain.Tests · WMS.Server.Tests · WMS.Admin.Tests · WMS.Web.UI.Tests
docs/                api-contract.md (hợp đồng HTTP) · admin-panel.md · implementation-plan.md
                     · desktop-sync-plan.md · drawing-bom-weldmap-plan.md · desktop-plan.md
                     · qc-data-control-assessment-plan.md · rust-desktop-server-plan.md
```

`.zcode/` (plans, workflow-drafts, workflow-runs) là metadata agent, KHÔNG phải source —
đừng đọc như tài liệu dự án, đừng commit ý nghĩa vào đó.

**Trạng thái git (27/11/2026): rất nhiều thay đổi CHƯA commit**, gồm `src/WMS.Admin/`,
`db/migrations/0006..0021`, `rust/`, `legacy/`, tài liệu QC/Rust và dashboard W2-17.
Nghĩa là `git show HEAD:…` hoặc so sánh với commit cũ sẽ KHÔNG khớp trạng thái đang chạy
— khi cần hiểu "code thật", đọc working tree, đừng đọc HEAD.

## Lệnh

```powershell
dotnet build WMS.sln                        # build toàn bộ
dotnet test tests/WMS.Domain.Tests          # 668 test, không cần DB
dotnet test tests/WMS.Admin.Tests           # 108 test, không cần DB (đo 28/11/2026)
dotnet test tests/WMS.Web.UI.Tests          # 91 test, không cần DB — hàng chờ, cache, change feed, debounce/lọc
$env:WMS_TEST_CONNECTION="Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"
dotnet test tests/WMS.Server.Tests          # 323 test khi có DB; thiếu env thì skip ở discovery
dotnet run --project src/WMS.Server -- --migrate        # áp migrations server
dotnet run --project src/WMS.Admin  -- --migrate        # áp migrations panel (ledger riêng)
dotnet run --project src/WMS.Server -- --create-admin --username u --password p   # admin API (app_user)
dotnet run --project src/WMS.Admin  -- --create-admin --username u --password p   # SuperAdmin panel
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-server.ps1      # MỘT bản dist\server\: panel + server self-contained
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/dev-fast.ps1          # build + test + chạy server & desktop .NET (KHÔNG mở browser)
cargo fmt --manifest-path rust/Cargo.toml --all
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo test --manifest-path rust/Cargo.toml --workspace                              # phần DB cần $env:WMS_TEST_CONNECTION trỏ DB dev 5433; xem trạng thái test live bên dưới
cargo run --manifest-path rust/Cargo.toml -p wms-smoke                              # parity đọc thật (cần API)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-qc-smoke            # vòng QC thật (GHI dữ liệu)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-register-smoke      # add welder qua outbox (GHI dữ liệu)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-register-write-smoke # materials/drawings/certificates + 409 (GHI dữ liệu)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-qc-import-smoke      # tải template QC rồi upload lại (multipart thật; không ghi)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-shadow-smoke         # so JSON .NET ↔ Rust (WMS_REFERENCE_URL, WMS_RUST_URL)
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-idempotency-smoke    # replay/refresh/reuse trên server Rust
cargo run --manifest-path rust/Cargo.toml -p wms-smoke --bin wms-cross-auth-smoke     # .NET login ↔ Rust refresh dùng chung session
# Các smoke xác thực cần $env:WMS_PASSWORD; dùng tài khoản được phép, không nhúng mật khẩu.
python scripts/verify-api.py                                                        # gọi mọi operation trong /openapi/v1.json, fail nếu 5xx
```

Cổng dev: API .NET `http://127.0.0.1:5232`, API Rust `http://127.0.0.1:5233`,
panel `5240`, PostgreSQL `127.0.0.1:5433` với PGDATA `D:/pgdata-wms`. Cluster 5432
là bản copy CŨ, **không dùng**. Khi chạy exe .NET trực tiếp từ repo root, exe KHÔNG
tự thấy `src/WMS.Server/appsettings.Development.json` — phải set
`ConnectionStrings__wms=Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms`
(và `ASPNETCORE_ENVIRONMENT=Development`), nếu không server rơi về 5432 và trả 503.
Mọi script chạy server/desktop/test phải ẩn cửa sổ (`CreateNoWindow`/`WindowStyle = Hidden`) —
người dùng đã phàn nàn console nháy liên tục.

### Live dev stack / parity gate (30/11/2026)

- PGDATA `D:/pgdata-wms` đã được tạo mới bằng PostgreSQL 17 `initdb`, UTF8, port 5433;
  database `wms` và 21 migration server đã apply. Không dùng cluster 5432.
- `dist/rust/wms-server-Release.zip` là package CŨ (build 28/11), thiếu route workforce
  hiện tại. Khi chạy parity phải build `wms-server` từ working tree; đặt
  `WMS_MIGRATIONS_DIR=D:/MyProject/welding-management-system/db/migrations`.
- Dữ liệu mẫu live: `SAMPLE-20261130` (5 welder, 8 certificate, 12 joint, 8 heat,
  3 task) do `scripts/seed-sample-project.py` tạo qua API .NET.
- `wms-shadow-smoke`: **PASS 30/30** trên .NET 5232 ↔ Rust 5233, cùng DB 5433.
  `wms-cross-auth-smoke`: **PASS** .NET login → Rust refresh → .NET logout và chiều
  ngược lại. `lastUsedAt` bị normalize trong shadow vì mỗi server cập nhật cùng
  `auth_session`; mọi field dữ liệu còn lại so nguyên vẹn.
- `wms-qc-smoke`: **PASS** trên Rust server với `WMS_ENABLE_WRITES=true` và
  `WMS_WRITE_MODULES=qc`; integration `qc_service` cũng xanh. Router write đã
  gộp task/notification action vào đúng segment `{id}` để tránh matchit conflict;
  attachment delete dùng `rows_affected()`, không dùng `fetch_optional` cho UPDATE
  không RETURNING. QC read giữ `coveragePercent` dạng Decimal/scale 2 để wire JSON
  `100.00` khớp .NET, không làm tròn qua `f64`.
- Test 30/11/2026: **full Rust workspace 550 PASS / 0 fail**; trong đó
  `wms-server --tests` 165 PASS (148 lib + 17 integration), manager 46 PASS,
  desktop 85 PASS; `cargo fmt --check` và `cargo clippy --workspace --all-targets
  -- -D warnings` PASS. Ba integration users/welder-detail/workforce và hai lỗi
  desktop/manager trước đây đã được sửa; không còn known failing test.
- Tài khoản live-check là tạm: sau khi verify phải `is_active=false` và xoá
  `auth_session` của user đó; không được để lại admin có mật khẩu ngẫu nhiên biết trước.

## Ranh giới kiến trúc (bắt buộc giữ)

- **WMS.Domain thuần tuyệt đối**: không IO, không reference project nào. Luật mới
  viết ở Domain làm hàm thuần, có test — server và panel cùng ĐỌC một luật.
- **WMS.Admin không được reference WMS.Server** — hai process độc lập, tự có
  `AdminDb`/`AdminMigrationRunner` nhỏ của mình (cố tình, tránh dính chác deploy).
- **Phân quyền theo dự án** (migration 0006): `project_member(user, project, role)`
  + `app_role_permission`. Cổng chặn DUY NHẤT của mọi endpoint project-scoped là
  `ProjectsService.EnsureCanAccess` (thành viên) và `EnsurePermission` (quyền lẻ,
  qua `ProjectPermissionGate` scoped — cache map 1 lần/request). Endpoint mới có
  phạm vi dự án BẮT BUỘC đi qua 2 hàm này; luật quyết định là
  `WMS.Domain.Security.ProjectPermissions.Allowed` (thuần, đã test).
- **Đồng bộ desktop (Wave 2S)**: mọi thao tác ghi đi qua `SyncService` (không gọi
  `ApiClient` ghi trực tiếp), mọi lần đọc đi qua `ApiClient.GetAsync` (đã có fallback
  cache). **Desktop Rust theo đúng luật đó**: QC (`PendingQcWrite`) và add welder
  (`PendingWelderWrite`) đều enqueue outbox rồi `drain_outbox`; KHÔNG gọi
  `create_qc_*`/`create_welder` trực tiếp từ UI.
- **Cache invalidation của desktop Rust** nằm ở `wms_sync::cache_keys` — port trực
  tiếp `WMS.Web.UI/Services/Sync/CacheKeys.cs`. `drain_outbox` gọi nó sau MỖI write
  thành công và xoá prefix qua `SyncStore::cache_drop_prefix`. Thêm endpoint/collection
  mới ⇒ thêm nhánh trong `invalidate_for`, nếu không màn hình sẽ phục vụ lại câu trả
  lời trước khi sửa (lỗi im lặng). Prefix là LIKE có ESCAPE — mã dự án chứa `%`/`_`
  không được phép nới rộng phạm vi xoá. Luật gửi lại là hàm thuần `WMS.Domain.Sync.SyncRules`. Desktop giữ
  `SqliteLocalStore` (`%LOCALAPPDATA%\WMS\sync.db`), web giữ `NullSyncStore` —
  web KHÔNG hứa "đã lưu chờ gửi" cho tới khi có IndexedDB (W3-02).
  Chi tiết + giới hạn: `docs/desktop-sync-plan.md`.
- **Catalogue quyền là CODE** (`ProjectPermissions` cho dự án,
  `WMS.Admin.Security.PanelPermission` cho panel); bảng chỉ là BẢN GÁN — key lạ
  bị bỏ qua khi kiểm tra, không bao giờ trao quyền vía. THÊM KEY = SỬA 3 NƠI:
  `ProjectPermissions` (Domain), `ProjectPermGroups` (panel, trang Vai trò), và
  seed gán quyền trong migration (0008 gán production.* cho vai trò 0006) —
  thiếu chỗ nào là một nút checkbox chết hoặc một key không ai gán được.
- **QC Data Control (25/11/2026)**: 18 endpoint `/api/v1/projects/{code}/qc/*` là
  evidence layer append-only, natural key `(project_id, weld_map_drawing_no, joint_no)`,
  KHÔNG phải pipeline thứ hai và KHÔNG lưu trạng thái thủ công. Request/result/defect/
  repair/hold là fact; chỉ link `result_inspection_id` / `reexam_inspection_id` được
  `NULL → fact id`. Quyền: `quality.view` (đọc/summary), `quality.edit` (ghi),
  `quality.approve` (release); maker-checker chặn người đã set hold tự release.
  Mọi write QC là idempotent user-scope, trả `422 unique_violation` khi trùng
  `reportNo`/repair, `422 rejected_by_rule` khi vi phạm luật, KHÔNG 409. Change feed
  dùng `GREATEST(updated_at, created_at)` cho `qc_inspection`/`qc_repair` (migration 0016).
  Import/export Excel (`inspections:import` / `inspections:export`) all-or-nothing,
  `rowErrors` theo số dòng Excel; template có dòng ví dụ `WM-EXAMPLE` cố ý không có
  trong weld map nên upload template nguyên bản phải `422`. Job approval là bảng DUY NHẤT
  có transition `Prepared → Approved/Rejected`; snapshot bất biến, báo cáo chỉ đọc snapshot.
  Qualification gate trả `NotJudged` khi thiếu dữ liệu — KHÔNG suy ra `Eligible`.
  Đọc `docs/api-contract.md` §3.3b + §1.7 trước khi sửa endpoint QC.
- **Pipeline sản xuất theo mối hàn (2026-10-31)**: 6 bước
  `Cutting → Dimension → FitUp → Welding → Visual → NDT` ghi vào
  `joint_stage_event` — APPEND-ONLY (model A, không version, không 409), neo
  natural key weld map (`weld_map_drawing_no` + `joint_no`, KHÔNG phải
  `weld_map_row.id` — sổ nhập lại theo batch). Trạng thái hiện tại KHÔNG LƯU:
  suy dẫn mỗi lần đọc bằng `WMS.Domain.Production.JointStageRules` (bước hiện
  tại = bước đầu tiên chưa đạt; ghi Failed vào bước đã đạt = mở lại pipeline).
  UI cập nhật lạc quan khi IsQueued bằng CHÍNH luật này chạy client-side —
  đừng đổi luật một chỗ. Báo cáo 3 format (xlsx/pdf/docx) gom nội dung MỘT chỗ
  ở `JointProductionReportBuilder`, chữ báo cáo tiếng Việt vì khách đọc.
- Hai kho tài khoản KHÔNG trộn: `app_user` (app thao tác, role Admin/Operator,
  phiên ở `auth_session`) và `admin_user` (panel, phiên ở `admin_session`).
  Guard: không tự tắt chính mình; SuperAdmin còn hoạt động cuối cùng không bị tắt/hạ.
- **Rust server write pilot (28/11/2026)**: `wms-server` chỉ được GHI khi
  `WMS_ENABLE_WRITES=true` (mặc định thiếu/sai flag = read-only, route ghi vắng
  khỏi router). Pilot DUY NHẤT là Materials create/update/delete (D23 trong
  `docs/api-contract.md` §7.1); thêm write Rust mới = phải qua parity trên DB
  clone + rollback trước, KHÔNG mở thêm endpoint ngoài hợp đồng. Client không
  đổi code — path/envelope/status khớp .NET. `wms-manager` dùng chung ledger
  `admin_schema_migration` với panel (`db/migrations-admin/0002` là migration
  manager đầu tiên, ĐÃ áp thật lên DB dev qua Manager — chạy lại trả `applied=[]`,
  panel .NET `--migrate` xác nhận already up to date); Manager UI Members/Roles/
  Sessions còn placeholder — không hứa manager thay WMS.Admin.
- **wms-manager phiên CLI/UI lưu session trong Windows Credential Manager** (target
  `WMS.Manager.Session.<sha256(data_dir\0backend)>` — scope theo backend +
  data_dir, KHÔNG còn session.json; flag cũ chỉ là alias tương thích). UI
  "Remember this device" ghi token bằng `CRED_PERSIST_SESSION` — sống trong phiên
  Windows, không persist ra đĩa; lỗi DB tạm không được xoá credential. Mật khẩu
  đọc từ `WMS_MANAGER_PASSWORD` khi thiếu `--password`; `--print-token` chỉ dành
  cho headless client — bật nó là tắt `remember`. Đừng thêm lại file session
  plaintext. `PgAdminStore` giữ tokio runtime trong `Mutex<Option<Runtime>>` và
  Drop đóng trên thread riêng NGOÀI mọi async context — runtime drop trong task
  của Tokio là panic (CLI status/migrate thoát mã 0 sau khi sửa).
  `ProcessState` serialize `startedAt` camelCase khớp `WmsServerProcessManager`
  của panel, đọc được cả JSON kiểu cũ.
- **Org fence Rust/.NET (28/11/2026):** lookup dự án theo `code + org_id +
  deleted_at IS NULL` PHẢI chạy trước permission gate. Cross-org/missing/deleted
  trả **404**; cùng org nhưng không có membership hoặc thiếu quyền trả **403**.
  `project_member` cũ lệch org phải bị bỏ qua (`pm.org_id = p.org_id`). SQL đọc
  project change feed cũng phải có `p.org_id = caller.OrgId` — `project.code` là
  duy nhất toàn hệ thống nên chỉ `WHERE code` sẽ trả đúng dự án **của org khác**.
  Test `org_fence.rs` + `ProjectChangesOrgScopeTests` giữ hàng rào này.
- **Launcher server package:** `rust/scripts/start-rust-server.ps1` dot-source
  `ConnectionString.ps1`; build package phải copy helper đó cạnh launcher và chạy
  `tests/ConnectionString.Tests.ps1` trước khi zip. Converter mã hoá
  username/password/database, giữ option tương thích, hỗ trợ integrated auth và
  từ chối port/alias mâu thuẫn. URL chỉ đi qua environment, không argv.
- **Dashboard dự án (W2-17, 2026-11-05)**: `GET /api/v1/projects/{code}/dashboard`,
  quyền `production.view`, **chỉ đọc, không bảng tổng hợp** — suy dẫn mỗi lần đọc
  (`DashboardService` + aggregator thuần `DashboardAggregator`). Map joint → DTO
  PHẢI qua `JointProductionMapping` (dùng chung với màn Production) — đừng viết
  lại luật suy dẫn ở chỗ thứ hai. `certificate`/`task` KHÔNG có `project_id` nên
  tile alert là **toàn công ty**, UI phải ghi rõ "Company-wide", đừng giả vờ gắn dự án.
  `GET` này bị cache client ⇒ `CacheKeys.InvalidateFor`/`InvalidateForEntity` phải
  xoá prefix dashboard cho mọi write dự án + `joint_stage_event` + `certificate`/`task`.
  Dashboard nằm ở route `/` (đã thay `Home.razor`).
- **Luồng vào app — ProjectGate (08/11/2026)**: đăng nhập xong, MainLayout
  KHÔNG render shell khi chưa có dự án hiện tại — `Shared/ProjectGate.razor`
  chiếm cả cửa sổ (không có route riêng). Bấm hàng trong gate chỉ là ĐÁNH DẤU
  lựa chọn; nút "Enter project" mới gọi `ProjectState.SelectAsync` → `Changed`
  → shell hiện ra tại URL đang đứng (không NavigateTo — deep-link giữ nguyên).
  Sidebar KHÔNG còn bộ chuyển dự án (`sb-project-*` đã xoá cả markup lẫn CSS):
  muốn đổi dự án là sign-out rồi đăng nhập lại — dự án thuộc về phiên, không
  thuộc về màn hình. Sign-out gọi `ProjectState.ClearAsync()` xoá key
  `wms.project`: lần đăng nhập kế LUÔN qua gate, và `InitializeAsync` KHÔNG
  auto-select kể cả khi tài khoản chỉ có 1 dự án (đã từng có — bỏ rồi). State
  "Pick a project in the sidebar" của Dashboard/Materials/WeldMap/Production/
  Drawings chỉ còn là fallback, không phải luồng chính.

## Quy ước code

- Comment code: tiếng Anh, giải thích WHY (đọc file nào cũng theo văn phong này).
  Comment migration SQL: tiếng Việt, cùng tinh thần.
- Repository: SQL thuần qua `Db`/`AdminDb` (bind tham số, đọc theo TÊN cột),
  method ĐỒNG BỘ — không ORM, không async SQL.
- Mọi instant là UTC (TIMESTAMPTZ); ngày là DateOnly. Lỗi trả về MỘT envelope
  (`ErrorResults`), exception có kiểu (NotFound/Forbidden/Validation...).
- Migration file: KHÔNG `BEGIN;/COMMIT;` (runner tự bọc transaction), `IF NOT EXISTS`
  mọi chỗ, id phải sort được (`0007_...`). **File đã áp là hồ sơ lịch sử — sửa file
  đã chạy sẽ bị checksum từ chối; thêm migration mới thay vì sửa.**
- Package quản lý tập trung qua `Directory.Packages.props` — thêm version ở đó.

## Bẫy đã từng dính (đọc kỹ)

- **Blazor interactive page không được sync-over-async**: `.GetAwaiter().GetResult()`
  / `.Result` trong `OnInitializedAsync` khi prerender = deadlock im lặng (continuation
  xếp vào đúng `RendererSynchronizationContext` đang bị chặn). Mọi IO có await →
  để method async và await hết (vd `WmsServerProcessManager.ReadStatusAsync`).
- `app_user.role` là TEXT + CHECK ('Admin','Operator'), KHÔNG phải enum Postgres.
  `username`/`code` là citext — đọc qua Npgsql cần `EnableUnmappedTypes()` (đã bật
  ở cả server lẫn panel). Cluster dev 5433 dùng collation `C`: citext fold hoa/thường
  ASCII nhưng không hứa Unicode case-fold cho dấu tiếng Việt; test parity phải vary
  chữ ASCII hoặc đổi collation DB một cách có chủ đích trước khi đòi hỏi điều đó.
- Đổi `appsettings.json`/schema panel: panel KHÔNG tự dọn PID cũ — boot có
  `ClearIfStale`; state lưu bảng `admin_state` (chính là nơi giữ PID WMS.Server
  mà panel đã bật).
- Tắt WMS.Server từ panel = `taskkill /PID x /T /F`, CHỈ tắt được tiến trình panel
  đã bật (PID trong `admin_state`). Service PostgreSQL điều khiển bằng `sc.exe`,
  cần quyền Administrator — lỗi thiếu quyền phải hiển thị cho người dùng, không nuốt.
- Chạy exe trực tiếp từ `bin/` cần `wwwroot` copy theo output (csproj panel đã cấu
  hình `CopyToOutputDirectory`) — nếu thêm static file mới mà build không copy,
  kiểm tra ItemGroup đó.
- Test DB (`WMS.Server.Tests`) tạo database tạm → user PostgreSQL cần CREATEDB.
- **Máy dev DB chuẩn là 5433 (pgdata `D:/pgdata-wms`)** — `appsettings.Development.json`
  của server và `appsettings.json` của panel cùng trỏ đó. Instance 5432 (Program Files)
  là bản copy cũ, không dùng. Test chạy ngay trên database `wms` của 5433 (không phải
  DB tạm) — dữ liệu test trộn với dữ liệu thật là chấp nhận được trên máy dev.
- **IdempotencyMiddleware bọc Response.Body bằng ResponseCapture** — mọi path Exception
  PHẢI restore stream gốc (Dispose capture) trước khi rethrow, nếu không error envelope
  của wrapper ngoài ghi vào buffer mồ côi ⇒ client nhận status đúng nhưng BODY RỖNG.
  Đã từng mất cả buổi tối vì 404/400/422 "im lặng" — curl thấy status, không thấy lời.
- **NpgsqlParameter phải có ParameterName**: `new() { Value = x }` không tên để
  placeholder `@x` không bind, PostgreSQL đọc `@x` thành toán tử `@` lên cột citext
  ⇒ `42883: operator does not exist: @ citext`.

## Bẫy panel Blazor Server (đã từng mất cả buổi chiều vì những cái này)

- **KHÔNG thêm `<AntiforgeryToken />` vào EditForm có `FormName`** — framework TỰ
  chèn một token; thêm nữa là form mang HAI field cùng tên, trình duyệt POST
  "X&X" → antiforgery từ chối bằng **400 trắng không lời**. Curl gửi 1 field
  nên KHÔNG tái hiện được — form mới luôn phải thử qua trình duyệt thật.
- Log stdout của exe bật từ script có thể **detach im lặng** — "log không có
  gì" KHÔNG có nghĩa là "request không đến". Khi nghi, tự instrument ghi file
  thay vì tin stdout.
- Trang HTML panel phải có `Cache-Control: no-store` (đã cắm ở Program.cs):
  trình duyệt dùng lại trang cache = token cũ lệch cookie = 400 không lời.
- Data Protection keys **persist** tại `data-protection-keys/` cạnh exe với
  `SetApplicationName("WMS.Admin.v2")` — restart panel không làm hỏng phiên;
  đổi app name = vô hiệu mọi cookie đang phát (hợp lệ khi muốn "xoá sổ").
- Cookie antiforgery đặt **SameSite=Lax** (Strict làm automation/embedded
  browser không gửi cookie trên navigation từ origin mờ). CSRF vẫn do token.
- `WebApplication.CreateBuilder` trong panel ghim `ContentRootPath = AppContext
  BaseDirectory` — chạy exe từ thư mục nào cũng được; KHÔNG bỏ dòng này.
- `blazor.web.js`/static web assets chỉ resolve khi chạy Development hoặc từ
  bản `dotnet publish`; chạy exe bin với Production sẽ 404 JS/CSS.
- Plain `@bind` commit ở `onchange` — automation fill không trigger change thì
  circuit nhận giá trị RỖNG (lưu được nhưng lưu rỗng!). Form cần commit từng
  keystroke dùng `@bind:event="oninput"` (trang Cấu hình đã làm vậy).
- WMS.Server exe chạy trực tiếp KHÔNG đọc launchSettings — cổng đến từ
  `Urls` trong appsettings (đã đặt `http://127.0.0.1:5232`). Đổi cổng qua
  ExtraArgs `--urls ...` ở trang Cấu hình.
- **Bản cửa sổ**: WMS.Admin là WPF + WebView2 (TFM `net10.0-windows10.0.17763.0`
  như WMS.Desktop, OutputType WinExe, script helper `setup-machine.ps1` được
  csproj stage cạnh exe). Windows TFM làm mất implicit usings của Web SDK — csproj
  đã thêm `<Using Include="System.IO"/>`/`System.Net.Http`. Log ghi `logs\panel.log`
  (WinExe không console). `--headless` = chạy không cửa sổ. Trang `/setup` (tự cài
  môi trường máy mới) KHÓA khi đã có admin — đừng phá khóa này.
- **Đặt tên inject trong .razor KHÔNG được trùng tên class/type** (vd `@inject
  FooService Foo` khi file có `class Foo`): lỗi CS0542 khó hiểu ở dòng khác. Đã
  dính 3 lần (Login/Members/Accounts/Setup) — quy ước: `@inject XxxService XxxSvc`.
- "Ghi nhớ đăng nhập" = phiên 30 ngày trong `admin_session` + cookie bền;
  MẬT KHẨU không lưu — đừng thêm chỗ lưu mật khẩu, kể cả localStorage.

## Bẫy đồng bộ (Wave 2S — đọc trước khi đụng Services/Sync)

- **Idempotency-Key giờ phủ MỌI verb ghi** (POST/PUT/PATCH/DELETE), và `Lookup` so cả
  `scope` (method + path) lẫn `request_hash`. Đừng "tối ưu" bằng cách bỏ scope — hai PATCH
  khác dòng thường có body giống nhau, và bỏ scope là replay sai response.
- **Replay phải gửi ĐÚNG BYTES đã lưu** (`ApiClient.SendStoredAsync`), không serialize lại.
  Hash so sánh là hash body; một null bị bỏ khác đi là `409 idempotency_key_reuse`.
- **Cache chỉ fallback khi lỗi ĐƯỜNG TRUYỀN.** 403/404/500 là server trả lời — phục vụ bản
  cũ thay cho lời từ chối là giấu quyền vừa bị thu hồi. Đừng bắt `ApiException` trong
  `GetAsync`.
- **Đọc cache và xoá cache phải khớp khoá**: `CacheKeys.For` (path + query đã sắp xếp) và
  `CacheKeys.InvalidateFor` (prefix). Ghi qua địa chỉ toàn cục (`/api/v1/drawings/5`) KHÔNG
  tự biết dự án — phải truyền `projectCode` xuống, nếu không cache của register dự án đó
  vẫn phục vụ dòng cũ.
- **Một entry hỏng chặn các entry sau trên cùng `resource_key`** — và chặn đó phải đọc từ
  KHO mỗi lượt gửi, không chỉ trong lượt phát hiện. Quên là lượt sau gửi tiếp một chuỗi
  thay đổi dựa trên version chưa từng tồn tại.
- **`updated_at` = `now()` lúc BẮT ĐẦU transaction** ⇒ change feed lùi cursor 2 phút
  (`SyncOptions.ChangeCursorOverlap`). Đừng dùng `updated_at` lớn nhất làm cursor.
- **Sign-out xoá cả cache và hàng chờ** (`SyncService.ClearForSignOutAsync`). Giữ lại hàng
  chờ của người trước trên máy dùng chung là sai hướng, dù mất một ít công đã nhập.
- **`NullSyncStore.IsPersistent = false`**: `SyncService` ném lỗi mạng thay vì xếp hàng.
  Đừng "sửa" bằng cách cho web xếp hàng vào bộ nhớ — reload là mất.
- Trang mới có thao tác ghi: dùng `Sync.PostAsync/PatchAsync/PutAsync/DeleteAsync`, và xử
  lý nhánh `IsQueued` (cập nhật lạc quan nếu là PATCH/DELETE trên dòng đã có; KHÔNG chèn
  placeholder cho POST vì row chưa có id server).

## Bẫy UI (rail sidebar + CSS scoped — đã mất buổi chiều vì mấy cái này)

- **Rail thu gọn ẩn nhãn PHẢI dùng `display: none`, KHÔNG `opacity: 0`**: nhãn
  vô hình vẫn chiếm chỗ trong hàng flex, icon nav bị đẩy lệch khỏi tâm 32px của
  rail (đo được: icon nav ở 20px, project ở 32, avatar ở 32 — một rail ba trục).
  Hàng nav có chiều cao cố định 40px nên `display: none` không làm gì nhảy.
  Nhãn nhóm chỉ cần `color: transparent` + hàng 16px (ranh giới = khoảng thở,
  KHÔNG vẽ dash lơ lửng). Rule rail cũng phải được **trả lại trọn vẹn trong
  drawer** (`@media max-width:1023.98px`): drawer là layout mở, không dính
  flex-column của rail.
- **Nhãn nhóm trong rail phải `font-size: 0`, không chỉ `color: transparent`**:
  chữ trong suốt vẫn giữ min-content ("Production" ~104px), đẩy flex column
  rộng hơn rail 64px ⇒ thanh cuộn ngang dưới `.sb-nav-scroll` (nút ◄ ►). Đo
  bằng `scrollWidth` của scroller, đừng kết luận bằng mắt.
- **Logo trong `.sb-head` LÀ nút thu gọn duy nhất** (08/11/2026) — không có nút
  riêng; `.brand` là `<button>` phải tự đè rule `button` toàn cục (app.css,
  nền primary + height 40px) và title/aria-label đổi theo trạng thái rail. Bấm
  logo điều hướng KHÔNG còn: Dashboard là link đầu của nav.
- **`.chip` là class TOÀN CỤC của app** (có `::before` chấm màu). Trang mới cần
  pill trạng thái phải đặt tên riêng (Dashboard dùng `.pill/.pill-fail/.pill-warn`)
  — dùng lại `.chip` là xuất hiện chấm thừa.
- **Con số stat KHÔNG tô màu theo trạng thái** (xanh/đỏ/hổ phách). Trạng thái nói
  bằng icon + dòng phụ; "0 failed" phải màu chữ thường — đỏ chỉ cho hỏng thật.
- **Web dev server KHÔNG serve `WMS.Web.UI.styles.css`** (404 khi `dotnet run`
  src/WMS.Web): bundle scoped CSS nằm ở `bin/`, dev server serve `wwwroot` của
  project. Lỗi CÓ SẴN từ trước, ảnh hưởng mọi trang — kiểm tra layout bằng cách
  inject bundle tay, hoặc chạy bản desktop/publish (nơi bundle được copy).
  Đừng nhầm nó với lỗi do trang mới.
- Cửa sổ desktop có `MinWidth="360" MinHeight="480"` (`MainWindow.xaml`) — kéo
  nhỏ hơn thì drawer + mobile-bar lo, nhưng đừng hạ ngưỡng này xuống nữa.
- **DPI awareness của desktop khai trong `app.manifest` (PerMonitorV2), đừng set
  bằng code**: WPF không manifest = SystemAware — render MỘT lần theo DPI chụp
  lúc khởi động, DWM co bitmap khi kéo sang màn khác scale (mờ từ 14" 150% sang
  24" 100%). Set awareness bằng code trong OnStartup đua với WPF tự chốt và fail
  im lặng — vẫn SystemAware mà không có lỗi nào. Đo lại sau khi sửa, đừng nhìn
  bằng mắt: bar đúng là `GetDpiForWindow` **ĐỔI theo monitor** khi kéo cửa sổ
  qua ranh giới (144↔96). Cửa sổ WPF báo awareness 2 (PerMonitor V1) KỂ CẢ khi
  manifest khai V2 — WPF tự kẹp context V1 cho cửa sổ mình; đừng đuổi theo con
  số 3 (đã thử cả manifest V2-only lẫn V2 + `true/pm` 2005: cùng ra 2, cùng tự
  render lại đúng DPI). Chỉ cần đúng một thẻ `dpiAwareness` 2016.
- **Cửa sổ mở THẲNG vào maximized thì `RestoreBounds` là `Rect.Empty` = 4 số
  NaN**: WPF chỉ ghi RestoreBounds cho cửa sổ đã từng sống ở trạng thái normal
  ít nhất một lần. Lưu placement lúc đóng bằng `window.RestoreBounds` khi
  maximized vì thế serialize NaN → System.Text.Json ném "number values such as
  positive and negative infinity cannot be written as valid JSON" → dialog lỗi
  MỖI lần đóng (đã dính 08/11/2026). Khuôn đúng ở `WindowPlacement.cs`: nhớ
  shape normal mà Apply/Save đo được trong phiên, chỉ tin RestoreBounds khi
  `double.IsFinite` đủ 4, và catch của chỗ ghi file nhớ JsonException — hỏng
  một lần ghi placement phải là dòng log, không phải dialog lúc shutdown.
  **Đóng lúc MINIMIZE còn có sentinel thứ hai**: shell đậu cửa sổ ở ~-32000 —
  số HỮU HẠN nên lọt qua mọi check NaN — `Measured` vì thế còn kiểm tra hình
  nằm trong virtual screen; minimized coi như maximized (dùng RestoreBounds/
  remembered, không đo Left/Top).
- **Dò WebView2 runtime hỏi CHÍNH API loader** (`CoreWebView2Environment
  .GetAvailableBrowserVersionString()`), đừng dò registry HKLM: runtime cài
  per-user (máy xưởng không có quyền elevate) nằm ở HKCU — dò HKLM là từ chối
  khởi động trên máy mà cửa sổ lẽ ra chạy được (WMS.Admin từng dính cùng mẫu).
  Renderer/GPU của WebView2 chết giữa phiên KHÔNG thành managed exception —
  `MainWindow` phải hook `BlazorWebViewInitialized` → `CoreWebView2.ProcessFailed`
  ghi CrashLog, nếu không thì "khung trắng" không một dòng log.

## Bẫy import/export Excel (08/11/2026 — khuôn dùng chung materials/drawings/certificates/production)

- **Khuôn import**: parser thuần ở Domain (`MaterialImportParser`, `DrawingImportParser`,
  `CertificateImportParser`, `JointStageImportParser` — helpers chung ở
  `ImportCells`/`ImportRowIssue`), service gate quyền + tách lỗi, repo ghi multi-row
  VALUES chunk 200 trong MỘT transaction. All-or-nothing mọi nơi; lỗi theo dòng trả về
  envelope `rowErrors` (key = số dòng Excel, đã tính HEADER là dòng 1) và UI vẽ bằng
  `Shared/ImportIssuesTable.razor`. Cột export/import là MỘT danh sách trong parser
  (`Columns`) — export viết đúng shape import nên round-trip không hề gì.
- **UPSERT key từng entity**: Material `(project, heat_no)`, Drawing
  `(project, number, revision)` — cả hai có partial unique index sẵn, dùng
  `ON CONFLICT … WHERE deleted_at IS NULL`; Certificate `(welder_id, code)` KHÔNG có
  index — soi map trong transaction; JointStage là append-only, không upsert. Đếm
  created/updated bằng `RETURNING (xmax = 0)`.
- **UPDATE chỉ đụng cột file MANG (presence-based, sửa 08/11/2026 sau khi dính
  NULL-wipe)**: parser trả `PresentFields`/`PresentCustomFields` (header thực có của
  file); repo dựng nhánh `DO UPDATE SET` ĐỘNG từ map field→SET-arm cố định — file sửa
  một cột không được phép xoá trắng các cột nó không nhắc tới, `extra_json` gộp theo
  khóa (`existing || EXCLUDED`) thay vì đè cả object. Cột file MANG nhưng ô trống =
  xoá chủ ý (explicit null); cột không mang = giữ nguyên. File thiếu cột chuẩn KHÔNG
  phải lỗi — là `warnings` nêu phạm vi. Đừng bao giờ quay lại `SET col = EXCLUDED.col`
  toàn cột: đó là mất dữ liệu im lặng trên register đang sống (Drawing status Superseded
  còn bị reset về Current).
- **rowErrors dùng `SourceRow` của dòng, đừng tự tính**: parser đóng dấu số dòng Excel
  thật (1-based, header = 1) vào từng row record; service sinh lỗi riêng (welder không
  rõ, joint không có, verdict trùng ledger…) dùng `row.SourceRow` — công thức
  `HeaderRow + index + 2` sai khi có dòng trống giữa header và dữ liệu, và lệch với
  key của chính parser trong cùng envelope.
- **joint-stages:import có once-guard**: verdict trùng chính xác (joint, stage, result,
  event_date) với event đã có trong ledger bị từ chối nguyên file — append-only + không
  upsert key nghĩa là một file gửi lại (retry sau timeout) sẽ nhân đôi hồ sơ chất lượng
  và không có version nào cứu được. Muốn ghi lại thật sự → đổi ngày công việc.
- **PostFileAsync đi qua đường SendAsync chung** (sửa 08/11/2026): Idempotency-Key
  đính cho MỌI import (máy chủ giữ response nên retry 401 gửi lại đúng bytes được
  replay — multipart phải giữ nguyên boundary qua lần retry, SendAsync đã copy header),
  refresh-retry 401 hoạt động, và SAU khi import thành công `InvalidateForImportAsync`
  xoá cache đọc theo cùng `CacheKeys.InvalidateFor` — thêm endpoint import MỚI = thêm
  case tương ứng trong `CacheKeys` (case `:import` của collection), thiếu là offline
  phục vụ register cũ sau import.
- **Số chứng chỉ issuer là duy nhất TOÀN CÔNG TY** (`idx_cert_issuer`): file trùng số
  trong file (parser chặn) hoặc trùng với chứng chỉ KHÁC (pre-check
  `FindByIssuerCertNos` qua index) phải trả 422 + rowErrors — để unique index ném lỗi
  giữa transaction là 500 không lời, cả file chết mà không biết sửa dòng nào.
- **Revision là bắt buộc với drawing import** (header thiếu Revision = từ chối cả file;
  ô trống = lỗi dòng): revision là nửa khóa upsert — file không nêu revision sẽ tạo
  revision `''` cạnh revision thật thay vì sửa, im lặng.
- **`DO UPDATE SET` phải qualified tên cột**: `updated_by = COALESCE(@who, updated_by)`
  là lỗi 42702 "ambiguous" (cột tồn tại ở cả target lẫn EXCLUDED). Dùng
  `material_item.updated_by` / `drawing.updated_by`. Đã mất một vòng debug vì probe
  psql thủ công không đủ cột để lộ lỗi.
- **Route `:verb` PHỤ thuộc group prefix**: `group.MapPost("/certificates:import")`
  với group `/api/v1/certificates` cho ra `/certificates/certificates:import` — 404
  thầm lặng. Route động từ phải để đường tuyệt đối trên `app` (xem
  CertificatesEndpoints). `bool` query param KHÔNG có default thì thiếu param là 400 —
  viết `bool template = false`.
- **Import/explort là online-only** (PostFileAsync không qua outbox — file bytes
  không xếp hàng được). Quyền tái dùng đúng key của nút tạo/sửa của trang đó, không
  thêm key mới.
- **Export phải expose `Content-Disposition` qua CORS** (`WithExposedHeaders` trong
  Program.cs): header đó không phải safe-list, browser giấu khỏi WASM client là mọi
  file tải về tên "download.xlsx". Client còn có fallback parse thô trong
  `ApiClient.GetFileAsync`.
- **`<input type=file>` thường với `@onchange` KHÔNG hoạt động trong WASM** — picker
  mở, chọn file xong im lìm (đã từng là bug của trang WeldMap từ trước). Phải dùng
  `<InputFile>` của Blazor (`InputFileChangeEventArgs`, `args.File`,
  `OpenReadStream`). Nút bấm mở picker vẫn là JS eval click vào input ẩn có
  attribute data-* riêng của trang.
- **Số thập phân trong file import dùng dấu CHẤM**, dấu phẩy bị TỪ CHỐI hẳn
  (`ImportCells.TryParseQuantity`) — invariant đọc "1,234" là một nghìn hai trăm ba
  mươi bốn, người gõ lại gần như luôn muốn 1,234. Số sai gấp đôi còn tệ hơn dòng bị
  từ chối.

## Tài liệu cần đọc trước khi sửa vùng nhạy cảm

- Sửa API/endpoint: `docs/api-contract.md` (hợp đồng mà desktop/web đang code theo).
  Dashboard dự án: §3.10 + quyết định D21. Thêm endpoint ⇒ thêm dòng vào bảng tổng
  hợp §6 và sửa dòng "Tổng: N endpoint".
- Sửa phân quyền/members: `docs/admin-panel.md` + `db/migrations/0006_project_roles.sql`.
- Sửa đồng bộ/offline/cache/change feed: `docs/desktop-sync-plan.md`
  + `docs/api-contract.md` §1.7, §5.1, §5.4.
- Sửa bật/tắt server / trang Cấu hình / tự động dò: `docs/admin-panel.md`
  (mô hình PID trong `admin_state`, guard "chỉ tắt được tiến trình panel đã bật").
- Sửa desktop/packaging: `docs/desktop-plan.md` + `scripts/build-desktop.ps1`.
- README.md đã cập nhật số liệu (56 bảng server sau 0021; DB dev dùng chung còn 10 bảng
  panel sau migration admin 0002 `backup_history`,
  **668 domain + 323 server + 108 admin + 91 UI** test đo 28/11/2026 (`dotnet build
  WMS.sln` 0 warning/0 error) — Server.Tests tích hợp đã chạy với
  `WMS_TEST_CONNECTION` trên DB 5433; thiếu env thì skip ở discovery.
  Rust `cargo test --workspace` **433 test** đo 29/11/2026; CI chạy cùng gate trên
  `windows-latest` với PostgreSQL 17 native + `WMS_TEST_CONNECTION`
  (`.github/workflows/ci.yml`), fail nếu gated test bị skip và upload artifact
  `wms-rust-win-x64`;
  khi thêm migration/test, sửa SỐ LIỆU ở cả README lẫn AGENTS.md — hai file cùng
  là nguồn đúng.
- **`wms-manager config` phải khai `--pgdata`**: guard "backup phải ngoài PGDATA" đọc
  `postgres.data_directory`; để trống thì trên máy chủ khác guard không có gì để so và
  im lặng cho qua. Cùng nhóm tham số: `--db-host/--db-port/--db-username/--db-name`
  cho `pg_dump`/`pg_restore`/`psql` (thiếu thì libpq rơi về OS user @ localhost:5432).
  Backend admin chọn bằng `--postgres-url` hoặc `WMS_MANAGER_DATABASE_URL`; thiếu cả
  hai là SQLite rollback (`admin.db`), không phải PostgreSQL — UI có hiển thị backend
  đang dùng, đừng đoán.

## Chạy thử trên máy dev

```powershell
# 1. DB (nếu chưa chạy): "C:/Program Files/PostgreSQL/17/bin/pg_ctl.exe" -D "D:/pgdata-wms" -o "-p 5433" start
# 2. API:  dotnet run --project src/WMS.Server --launch-profile http     (cổng 5232)
# 3. Web:  dotnet run --project src/WMS.Web    --launch-profile http     (cổng 5281)
#    App desktop: dotnet run --project src/WMS.Desktop   (cần API đang chạy)
# Đăng nhập cần admin: dotnet run --project src/WMS.Server -- --create-admin --username u --password p
```
Dự án có sẵn dữ liệu mẫu để xem dashboard: `W2M-DEMO` (6 mối hàn, chưa ghi bước)
và `db027211` (4 mối hàn: 1 done, 1 lỗi chưa sửa, 1 kẹt, 1 chưa bắt đầu).
Tạo tài khoản tạm để kiểm tra rồi **vô hiệu hoá lại** (`is_active = false`, xoá
`auth_session`) — đừng để lại admin có mật khẩu biết trước.
