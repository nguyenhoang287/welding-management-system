> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Kế hoạch chuyển nốt phần .NET (C#) sang Rust — từng slice nhỏ, an toàn

**Ngày gốc:** 29/11/2026 · **Cập nhật trạng thái:** 30/11/2026 · **Đang thực hiện.**
Trạng thái thực tế theo route xem [`docs/rust-cutover-matrix.md`](../rust-cutover-matrix.md); bảng tiến độ ở §8 được cập nhật theo working tree.

Kế hoạch này thay thế phần "công việc còn lại" của
[`rust-desktop-server-plan.md`](../rust-desktop-server-plan.md) (cập nhật 28/11/2026), vốn đã
lỗi thời ở một điểm quan trọng: phần mô tả nói write pilot duy nhất là Materials, nhưng
working tree hiện mount **nhiều nhóm route ghi** sau cùng một flag
(`rust/wms-server/src/routes.rs:168-320`: materials, weld-map import, joint-production,
welder/certificate, workforce, drawing, project, user, task, notification, attachment, QC).
Theo `AGENTS.md`, khi tài liệu và working tree lệch nhau thì đọc working tree — vì vậy
**Slice 0 của kế hoạch này là làm rõ sự lệch đó trước khi đụng vào code.**

---

## 1. Mục tiêu, phạm vi, giới hạn

**Mục tiêu:** đưa toàn bộ quyền ghi và bề quản trị còn do .NET giữ sang Rust, theo từng
slice có thể bật/tắt riêng, có bằng chứng parity trước khi bật, có rollback ngay lập tức.

**Phạm vi:** `src/WMS.Server`, `src/WMS.Admin`, `src/WMS.Desktop`, Rust workspace `rust/`,
scripts build/package, tài liệu hợp đồng API.

**Không làm (non-goal):** viết lại nghiệp vụ, đổi schema/contract, mở web/WASM/PWA,
restore production hoặc live DB swap (Rust đã từ chối có chủ đích,
`rust/wms-manager/src/service.rs:474-477`), xoá gói rollback .NET trước khi có lệnh cutover
riêng, và chạy hai bên ghi đồng thời trên cùng DB production.

**Nguyên tắc cốt lõi:** một entity chỉ có MỘT write owner tại một thời điểm; đọc parity
trước, ghi sau; shadow chỉ đọc/no-commit; thử ghi chỉ trên DB clone; mỗi slice tự rollback
bằng flag mà không cần khôi phục DB.

---

## 2. Cấu trúc của một slice

Mọi slice, không ngoại lệ, phải có đủ 8 mục trước khi được coi là xong:

| # | Trường | Nội dung bắt buộc |
|---|---|---|
| 1 | Phạm vi | Đúng 1 nhóm route / 1 concern; không gộp concern lân cận |
| 2 | Trạng thái trước | Ai là write owner hiện tại, bằng chứng `file:line` |
| 3 | Việc cần làm | File .NET nguồn → file Rust đích; luật thuần đưa vào `wms-core` có test |
| 4 | Parity trước | So JSON/status/error với .NET trên cùng snapshot; shadow read-only |
| 5 | Thử ghi | Chạy trên **DB clone**, replay/idempotency, audit, transaction, 409/422/403/404 |
| 6 | Exit gate | Lệnh cụ thể (§6) xanh + smoke liên quan; không nhận "chạy đại loại được" |
| 7 | Bật | Flag riêng của slice, mặc định **off**; master flag vẫn là `WMS_ENABLE_WRITES` |
| 8 | Rollback | Tắt flag slice → route biến mất, .NET lại là write owner; giữ binary .NET trong `dist\` |

Slice nào thiếu mục 4 hoặc 5 thì **không được bật**, dù code Rust đã viết xong.

---

## 3. Ma trận hiện trạng cần đối chiếu ở Slice 0

| Nhóm | .NET write owner (bằng chứng) | Rust hiện có | Đánh giá sơ bộ |
|---|---|---|---|
| Materials | `MaterialService` (pilot) | `routes.rs:172-186` | Đã có flag; cần xác nhận vẫn là pilot duy nhất được phép bật |
| Task / Notification | `TaskService`, `NotificationService` | `tasks.rs:196,250,332,383`; `notifications.rs:172,200,241` | Rust hoàn chỉnh, rủi ro thấp — nên làm slice ghi đầu |
| Welder / Certificate | `PeopleService.cs:68,157,189,395,463,535` | `routes.rs:203-218,245-247` | Cần shadow read parity (list/detail/export) trước |
| Workforce | service tương ứng trong `src/WMS.Server/Features/People` | `routes.rs:219-240`, `wms-server/src/workforce.rs` | Chưa kiểm chứng semantics |
| Drawing / WeldMap / Stage import | feature tương ứng | `routes.rs:174-199` | Import all-or-nothing + `rowErrors` cần golden test |
| Project | `ProjectsService.cs:39,88` (membership side-effect) | `routes.rs:241-243` | Cần test org fence 404/403 trước |
| User / Session | `AccountService.cs:44-176` (sign-in, rotate, revoke) | `users.rs:335,408,474,635` | **Split-brain**: session do .NET phát nhưng user do Rust sửa → làm auth trước |
| Production joint stage | `JointProductionService.cs:64,128,249` | route record/import có, service Rust cần đối chiếu `JointStageRules` | Append-only, rủi ro trung bình–cao |
| QC evidence + job approval | `QcControlService.cs:32,344,378`, `QcInspinationService.cs:42` | `routes.rs:280-320`, `wms-server/src/qc.rs` | Rủi ro cao nhất (maker-checker, snapshot, 422 rule) — làm cuối |
| Report/export log | `Features/Reports/*`, `Features/Excel/*` | `wms-file/src/report.rs`, `reports.rs` | Codec có, parity bề mặt chưa (§Phase 3) |
| Admin panel | `src/WMS.Admin/**` | `rust/wms-manager/src/**` | Thiếu Members/Roles/Sessions, dashboard, wizard (§Phase 4) |

Bảng trên là **phát hiện sơ bộ từ khảo sát**, chưa phải kết luận cuối — Slice 0 phải xác nhận
từng dòng và ghi kết quả vào một ma trận duy nhất lưu trong repo.

---

## 4. Các phase và slice

### Phase 0 — Làm sạch sự thật (2 slice, không đổi hành vi production)

| ID | Việc cần làm | Exit criteria |
|---|---|---|
| **P0-S1** | Đọc toàn bộ `src/WMS.Server/Program.cs`, `Endpoints/*.cs`, `routes.rs:26-320`; lập `docs/rust-cutover-matrix.md`: path+method · .NET owner `file:line` · Rust handler · flag hiện tại · parity evidence · trạng thái cutover | Ma trận khớp 100% route hai bên; mọi dòng "đã parity" có link test/smoke; sửa header lỗi thời của `rust-desktop-server-plan.md` |
| **P0-S2** | Chốt baseline: ghi commit/ngày baseline .NET và danh sách fixture golden; xác nhận `dotnet build WMS.sln` chạy xanh khi workspace đã ổn định | **Build .NET xanh 29/11/2026** (`dotnet build WMS.sln --nologo -v q`: 0 warning, 0 error); chỉ còn ghi commit/ngày baseline vào ma trận |

Không mở flag mới trong Phase 0.

### Phase 1 — Khung bật/tắt riêng cho từng slice (1 slice)

| ID | Việc cần làm | Exit criteria |
|---|---|---|
| **P1-S1** | `rust/wms-server/src/config.rs:17-25,70-91`: giữ `WMS_ENABLE_WRITES` làm master, thêm danh sách module bật riêng. Master thiếu/sai ⇒ read-only; khi master bật, danh sách rỗng = tất cả để tương thích deployment cũ. `routes.rs:168`: mỗi nhóm route đi vào nhánh riêng. Thêm log/metric `writer=rust|dotnet` cho mọi write route | Unit test: master off ⇒ không có route ghi; master on + chọn module thì chỉ module đó xuất hiện; test `405 + Allow: GET,HEAD` khi tắt (giữ test cũ) |

Đây là nền tảng để rollback từng slice — làm trước khi bật thêm module nào.

### Phase 2 — Chuyển quyền ghi theo risk ladder (9 slice, tuần tự)

| ID | Slice | Điều kiện vào | Exit criteria |
|---|---|---|---|
| **P2-S1** | Task + Notification | read parity; DB clone replay | Enable flag riêng; so response/audit/idempotency với .NET; soak 1 ngày; cross-auth smoke xanh |
| **P2-S2** | Welder + Certificate | shadow list/detail/export khớp | Thêm CRUD + import; golden 422 duplicate/CCCID/CertRules; flag riêng |
| **P2-S3** | Workforce (employment/availability/training) | đọc parity từng route | Golden overlap日期 + audit; flag riêng |
| **P2-S4** | Drawing + WeldMap + Stage import | read parity; import all-or-nothing | Round-trip .NET→Rust, `rowCount/created/updated/warnings` giống hệt; template lỗi `422` đúng dòng |
| **P2-S5** | Project create/update | org fence test xanh (khác org 404, thiếu quyền 403) | Membership side-effect + version 409 shadow trên clone; flag riêng |
| **P2-S6a** | Auth sign-in/refresh/logout | cross-auth hai chiều | **Phải xong trước P2-S6b**: session do Rust phát, .NET verify được và ngược lại; rotation/reuse/lockout/đếm failed attempt parity; `wms-cross-auth-smoke` xanh |
| **P2-S6b** | User CRUD + password + project access | P2-S6a xanh | Không còn split-brain; revoke session sau đổi quyền/đổi mật khẩu cả hai chiều |
| **P2-S7** | Production joint stage record/import | read parity dashboard + joints; `JointStageRules` test vector chạy cả hai bên | Append-only, natural key weld-map, Failed mở lại pipeline; golden export 3 format |
| **P2-S8** | QC writes (inspection/result/defect/repair/hold/release/job) + import | Full QC golden set, maker-checker, snapshot bất biến | Mọi 422 `unique_violation`/`rejected_by_rule`, idempotent user-scope, `NotJudged` không suy ra Eligible; **slice cuối cùng trong phase này** |
| **P2-S9** | Export log side-effect (report downloads) | Phase 3 xong | `enable_export_logging` (`config.rs:23-25`) chỉ bật sau khi report parity; audit ghi đúng transaction |

Mỗi slice xong thì cập nhật ma trận P0-S1 **trong cùng commit**; không để ma trận lệch code thêm một lần nữa.

### Phase 3 — Báo cáo / Excel / file (4 slice)

Khảo sát cho thấy `wms-file` **đã có** cả 3 codec `Xlsx/Pdf/Docx` (`wms-file/src/report.rs`,
`reports.rs:356-385`); cái thiếu là parity bề mặt, không phải thiếu format.

| ID | Việc cần làm | Exit criteria |
|---|---|---|
| **P3-S1** | Sửa lệch DOCX: margin Rust 600 twips vs .NET 720 (`QcReportDocx.cs`), grid cố định twips vs relative width | Golden `document.xml`: text tiếng Việt, margin, grid, A4 landscape, màu — byte-level hoặc normalized diff |
| **P3-S2** | Golden production report 3 format: fixture 2 joint (1 failed, 1 chưa tới stage), khoá `generated_at_utc` | XLSX so từng ô (giá trị + kiểu + freeze + màu); PDF so text trích xuất; DOCX so XML |
| **P3-S3** | Golden QC report 25 cột + counter line + note kỳ; `NotJudged` | Cùng chuẩn S2; `CellText` `0.##` vs `trim_decimal(...,2)`, defect 3 chữ số |
| **P3-S4** | Writer đa sheet + ô typed cho QC register/materials/drawings/certificates; `ExcelReader` visibility + fallback sheet parse-driven (`Features/Excel/ExcelReader.cs`); rà route export/import | Export .NET → import Rust → cùng `rowCount/created/updated/warnings`; stub `verification_shim.rs` đã xoá khỏi working tree |

### Phase 4 — Manager / admin (5 slice)

| ID | Việc cần làm | Exit criteria |
|---|---|---|
| **P4-S1** | Port luật thuần, không DB: `MembershipRules.CanAssign`, `AppRoleRules.CanDelete`, `AppAccountRules.CanWeaken`, `AdminAccessRules`, `zero_fill`, CPU delta, `SetupRules`, `decide_restore` | Test vector chạy cả .NET và Rust; self/last-super/inactive-role/restore rejection đúng |
| **P4-S2** | Members/Roles: SQL + CLI + UI (`main.rs:41-57` hiện chỉ có Admins/Audit/Backup…) | Tạo/gán/xoá role, chặn role inactive/system còn người giữ; audit delta quyền |
| **P4-S3** | Operator accounts (`app_user`) + phiên: reset/unlock/revoke | Guard Admin cuối trong transaction; revoke mọi session khi đổi quyền |
| **P4-S4** | Admin roles/direct permission + fresh-permission fence (`PanelGuard.cs:22-58`) | Cấp quyền → gọi được; thu quyền bằng session khác → bị từ chối ngay (cache invalidate) |
| **P4-S5** | Dashboard stats + machine health (`StatsRepository.cs:11-147`; `platform.rs:494-510` CPU=None, thiếu disks) | Zero-fill 14 ngày; CPU delta clamp 0..100; danh sách đĩa có adapter test |

**Quyết định riêng (cần user chốt):** Setup wizard, Windows Service mode, auto-start —
hiện là gap có chủ đích (`docs/admin-panel.md:250-251`). Không tự mở rộng khi chưa chốt.

### Phase 5 — Kết thúc .NET (3 slice, chỉ sau khi Phase 2–4 xanh hết)

| ID | Việc cần làm | Exit criteria |
|---|---|---|
| **P5-S1** | Đóng băng gate parity: `fmt/check/clippy/test/verify-rust.ps1` + shadow + idempotency + cross-auth + golden reports + org-fence | Tất cả xanh liên tục; không còn route ghi nào do .NET giữ (trừ non-goal đã chốt) |
| **P5-S2** | Chuyển traffic production sang Rust theo từng module, giữ `dist\server` / `dist\desktop` làm rollback | Soak đủ; flag từng module có thể tắt trong khi vẫn giữ DB nguyên |
| **P5-S3** | Archive `src/WMS.Desktop`, `src/WMS.Server`, `src/WMS.Admin`, `legacy/`; cập nhật `AGENTS.md`, scripts, docs | **Hành động không đảo ngược — xin lệnh riêng**, không nằm trong authorization của bản kế hoạch này |

---

## 5. Gate lệnh (chạy cho MỖI slice)

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
$env:WMS_TEST_CONNECTION = "Host=127.0.0.1;Port=5433;Database=wms;Username=<user>;Password=<secret>"
cargo test --manifest-path rust/Cargo.toml --workspace
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/verify-rust.ps1
```

Bổ sung theo slice: smoke tương ứng (`wms-smoke`, `wms-qc-smoke`, `wms-register-smoke`,
`wms-register-write-smoke`, `wms-qc-import-smoke`, `wms-shadow-smoke`,
`wms-idempotency-smoke`, `wms-cross-auth-smoke`); `python scripts/verify-api.py` khi đổi bề
mặt endpoint; `dotnet test` cho test .NET liên quan. Mọi script launch server/desktop phải
ẩn cửa sổ theo `AGENTS.md`.

Không embed mật khẩu: dùng `WMS_PASSWORD` / biến môi trường.

---

## 6. Rollback và an toàn dữ liệu

- Tắt flag slice ⇒ route ghi Rust biến mất ⇒ .NET lại là write owner; **không cần snapshot DB**.
- Master flag `WMS_ENABLE_WRITES` giữ nguyên là cầu dao tổng; giá trị lạ/missing = read-only
  (`config.rs:70-81`).
- `dist\rust\` là package riêng; `dist\server`, `dist\desktop` là rollback .NET — không được
  ghi đè bởi build Rust (`docs/rust-desktop-server-plan.md:47-48,536-538`,
  `scripts/build-server.ps1:12-67`, `scripts/build-desktop.ps1:18-41`).
- Shadow production: chỉ đọc, no-commit. Ghi thật chỉ trên clone hoặc deterministic replay.
- Không bao giờ để .NET và Rust cùng mutate một bảng trên production trong một ca test.

---

## 7. Rủi ro đã biết / cần chốt trước khi làm

1. **Tài liệu lệch code** — header kế hoạch nói Materials-only, `routes.rs` có nhiều nhóm
   write hơn. Đây là lý do P0-S1 đứng đầu; nếu bỏ qua sẽ bật nhầm quyền ghi.
2. **Split-brain session** — `users.rs` sửa user trong khi `AccountService.cs:44-176` phát
   session. Bắt buộc P2-S6a trước P2-S6b.
3. **QC/Production audit** — audit và nghiệp vụ phải cùng transaction; port riêng lẻ dễ tạo
   hai truth về trạng thái mối hàn. Để cuối.
4. **Stub codec** — stub tạm `verification_shim.rs` đã được xoá; parity file-level vẫn
   phải hoàn tất trước khi đóng gói deliverable (P3-S4).
5. **Baseline build đã xanh (29/11/2026)** — `dotnet build WMS.sln --nologo -v q` chạy xong với
   `0 Warning(s), 0 Error(s)` sau khi workspace ổn định. Lần trước bị harness huỷ do source
   identity thay đổi trong lúc chạy, **không phải lỗi code**; đã chạy lại thành công.
6. **Phạm vi admin** — wizard/service mode/prod restore là lựa chọn kinh doanh, không phải
   công việc kỹ thuật tự quyết.

---

## 8. Tiến độ của kế hoạch này

| Phase | Slice | Trạng thái |
|---|---|---|
| 0 | P0-S1 ma trận route, P0-S2 baseline build | P0-S1 có ma trận + shadow live 30/30; P0-S2 build baseline **xanh 29/11/2026**; P0-S1 được cập nhật cùng commit với mỗi gap đóng |
| 1 | P1-S1 flag theo module | **đã có** `WriteModules` + test gate; master thiếu/sai = read-only, list rỗng khi master bật = all để tương thích |
| 2 | P2-S1…P2-S9 | code/contract cho tasks/notifications/registers/workforce/users/QC đã có; **đã đóng** PUT weld-map-settings, nguồn settings import, envelope production 7 field, gate ManagePeople trên certificates:import, 400 body/path workforce, empty-file validation + auth audit/refresh/lockout parity; full workspace 550 PASS (`wms-server` 165) trước đợt sửa; cross-auth + QC smoke live PASS; **chưa module nào production cutover** |
| 3 | P3-S1…P3-S4 | goldens XLSX/PDF/DOCX và report parity một phần đã có; **đã sửa** header XLSX production (row 1-5, hết panic stage-only) và counter QC theo từng format; byte-level so file .NET và round-trip import/export chưa xong |
| 4 | P4-S1…P4-S5 | pure-rule/projection parity, PostgreSQL workspace round-trip đã có; **đã thêm** ExtraArgs allow-list + redaction, gate `dashboard.view`, audit `sign-in-failed:*` cả hai backend; vẫn thiếu backend grant CRUD, dashboard SQL stats/3 series, audit paging, live parity; đã thêm pure grant rules + zero_fill/cpu/disk + machine health wiring |
| 5 | P5-S1…P5-S3 (cutover + archive) | **được user authorize 30/11/2026**; đang chạy gate/freeze trước khi bật traffic |

Bản kế hoạch này không tự bật write production hay xoá .NET. Mỗi slice chỉ được ghi là
cutover sau khi parity, write test trên DB clone, soak và rollback gate đều xanh.

## Cập nhật đợt 11 (30/11/2026)

P5-S1 đã đóng: 2 endpoint thiếu, 6 import + field-sets PUT có DB test, 3 bug import/rule divergence, shadow 0/33. Manager UI vẫn có gap sản phẩm (xem ma trận); P5-S3 sẽ archive nguồn bằng cách DI CHUYỂN vào `archive/`, không xoá cứng, giữ `dist\server` / `dist\desktop` làm rollback.
