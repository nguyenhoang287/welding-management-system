# Ma trận cutover .NET → Rust — nguồn sự thái duy nhất

**Cập nhật:** 30/11/2026 · Sinh ra bởi P0-S1 của
[`docs/plans/remaining-csharp-to-rust-incremental.md`](../plans/remaining-csharp-to-rust-incremental.md).

Quy ước:
- **Shadow verified** = có trong `rust/wms-smoke/src/shadow.rs:8-29` (`READ_PATHS`) và gate
  so sánh JSON từng field giữa .NET và Rust trên cùng DB.
- **Route only** = Rust có handler/route nhưng CHƯA có bằng chứng shadow hoặc write parity.
- **Chưa có** = Rust chưa mount route.
- Write owner mặc định vẫn là .NET; Rust write chỉ tồn tại khi `WMS_ENABLE_WRITES=true`
  (`rust/wms-server/src/config.rs:70-81`).

| Nhóm | .NET owner (`src/WMS.Server/...`) | Rust (`rust/wms-server/src/...`) | Read | Write | Cutover |
|---|---|---|---|---|---|
| healthz / readyz | `Program.cs:330-355` | `routes.rs:30-31` | shadow verified (`/readyz` probe) | n/a | Rust có thể serve |
| auth login/refresh/logout | `Endpoints/AuthEndpoints.cs` (`Program.cs:356`) | `routes.rs:32-34`, `auth.rs` | shadow verified (`/api/v1/me`); **cross-auth live PASS 30/11/2026** | flag | .NET↔Rust refresh/logout dùng chung session đã verify |
| users | `Endpoints/UsersEndpoints.cs` (`Program.cs:357`), `Features/Accounts/AccountService.cs` | `routes.rs:129-135`, `users.rs` | **shadow live PASS** (list + sessions; `lastUsedAt` normalize vì server activity); integration `users_contract` PASS gồm CRUD/password/revoke/audit | flag | read/write contract đã verify; chưa production cutover |
| projects | `Endpoints/ProjectsEndpoints.cs` (`Program.cs:358`), `Features/Projects/ProjectsService.cs` | `routes.rs:36-39,241-243` | shadow verified (`/api/v1/projects`, `/{code}`) | flag | read có thể thay; write chưa |
| changes | `Endpoints/ChangesEndpoints.cs` (`Program.cs:359`) | `routes.rs:53-57`, `changes.rs` | **shadow live PASS** (company + project; `serverTime`/`nextCursor` loại, cursor byte parity có unit test) | — | read có thể thay |
| field sets | `Endpoints/FieldSetEndpoints.cs` (`Program.cs:360`) | `field_sets.rs` (GET luôn mount; PUT theo flag `projects`) | route only (chưa nằm `READ_PATHS`) | flag (projects) | read đã mount; write chưa cutover |
| drawings | `Endpoints/DrawingsEndpoints.cs` (`Program.cs:361`) | `routes.rs:62-65,174-199` | shadow verified | flag (import) | read có thể thay |
| materials | `Endpoints/MaterialsEndpoints.cs` (`Program.cs:362`) | `routes.rs:58-61,172-186` | shadow verified | flag — **pilot** | read có thể thay; write pilot |
| weld map + settings | `Endpoints/WeldMapEndpoints.cs`, `WeldMapSettingsEndpoints.cs` (`Program.cs:363-364`) | `routes.rs:40-52,174-199` | shadow verified (rows/batches/settings) | flag (import) | read có thể thay |
| production joints | `Endpoints/ProductionEndpoints.cs` (`Program.cs:365`), `Features/Production/JointProductionService.cs` | `routes.rs:40-49,200-202` | shadow verified (`joint-production`, `joint-stages:export`) | flag | write cần `JointStageRules` golden |
| QC | `Endpoints/QcEndpoints.cs` (`Program.cs:366`) | `routes.rs:280-320`, `qc.rs` | **shadow live PASS** (inspections + holds); write gate/scope/422 + integration `qc_service` + `wms-qc-smoke` live PASS | flag + module `qc` | read/write smoke đã verify; chưa production cutover |
| report writers (golden) | `Features/Reports/*` | `wms-file/src/report.rs` | golden XLSX header + PDF margin 30/36 pt + DOCX page/grid/màu theo hằng số .NET | — | chưa byte-level với file do .NET xuất |
| manager (Members/Roles/Sessions) | `src/WMS.Admin/**` | `wms-manager/ui.rs`, `core/workspace.rs`, `wms-core/manager/access.rs` | parity test: 9 panel permission keys + projection không lộ hash; PostgreSQL workspace round-trip PASS | n/a | UI pages có sẵn; live parity chưa chạy |
| dashboard | `Endpoints/DashboardEndpoints.cs` (`Program.cs:367`) | `routes.rs:38` | shadow verified (`generatedAtUtc` bị loại khi so) | — | Rust có thể serve |
| welders | `Endpoints/WeldersEndpoints.cs` (`Program.cs:368`) | `routes.rs:66-78,203-218` | shadow verified (3 path, 2 trang); `welder_detail_contract` PASS (detail/certificates/standing/fence) | flag | read contract đã verify; write chưa cutover |
| roster export | `Endpoints/RosterExportEndpoints.cs` (`Program.cs:369`) | `register_export::export_welders` (route đã mount) | route only (chưa nằm `READ_PATHS`) | — (GET) | shape đã port theo `ExcelWriter.WriteRoster`; chưa shadow verified |
| certificates | `Endpoints/CertificatesEndpoints.cs` (`Program.cs:370`) | `routes.rs:79-88,203-247` | shadow verified | flag | read có thể thay |
| workforce | `Endpoints/WorkforceEndpoints.cs` (`Program.cs:371`) | `routes.rs:89-100,219-240`, `workforce.rs` | **shadow live PASS** (5 read biến thể; readiness đã sửa về 3 nhãn .NET); `workforce_contract` PASS gồm CRUD/overlap/version/audit | flag | read/write contract đã verify; chưa production cutover |
| tasks | `Endpoints/TasksEndpoints.cs` (`Program.cs:372`) | `routes.rs:101-104,206-215`, `tasks.rs` | **shadow live PASS** (2 list biến thể) | flag | read đã verify; write chưa verify |
| attachments | `Endpoints/AttachmentsEndpoints.cs` (`Program.cs:373`) | `routes.rs:105-108,216-218`, `attachments.rs` | **shadow live PASS** (2 list biến thể) | flag | read đã verify; write chưa verify |
| notifications | `Endpoints/NotificationsEndpoints.cs` (`Program.cs:374`) | `routes.rs:103-106,205`, `notifications.rs` | **shadow live PASS** (2 list biến thể) | flag | read đã verify; write chưa verify |
| audit | `Endpoints/AuditEndpoints.cs` (`Program.cs:375`) | `routes.rs:89-92`, `audit.rs` | shadow verified (3 biến thể, kể cả `pageSize=0`) | append-only bởi service | Rust có thể serve |

## Ranh giới "chuyển đến đâu thì xoá C# đến đó"

**30/30 read path đã shadow live PASS ngày 30/11/2026** (`shadow.rs` READ_PATHS, .NET 5232 ↔ Rust 5233, cùng DB 5433):
`/api/v1/me`, `/api/v1/users`, `/api/v1/users/{id}/sessions`, `/api/v1/changes`, `/api/v1/projects/{code}/changes`,
`/api/v1/projects`, `/api/v1/projects/{code}`, `.../dashboard`,
`.../joint-production`, `.../materials`, `.../drawings`, `/api/v1/welders` (trang 1 + 2),
`/api/v1/certificates`, `.../qc/inspections`, `.../qc/holds`, `/api/v1/welders/{id}/employment|availability|availability/blocks|training|readiness`, `/api/v1/notifications` (2 biến thể), `/api/v1/attachments` (2 biến thể), `/api/v1/tasks` (2 biến thể), `/api/v1/audit` (3 biến thể). Với changes,
`serverTime` và `nextCursor` bị loại khi so (đồng hồ từng server); byte parity của cursor
được unit test riêng trong `wms-server::changes`.

Đây là vùng duy nhất đủ điều kiện "đã chuyển xong" về mặt đọc. Tuy nhiên **xoá endpoint .NET
trước khi traffic production chuyển sang Rust sẽ làm mất API** — strangler yêu cầu Rust serve
trước, .NET archive sau (P5-S2 → P5-S3). Vì vậy không xoá C# chỉ dựa trên shadow parity.

Write: chưa có module nào đạt cutover production. `WMS_ENABLE_WRITES=true` là master switch;
`WMS_WRITE_MODULES` chọn module được mount (rỗng = tất cả để tương thích hành vi cũ).
QC có test gate riêng, nhưng chưa mở quyền ghi production.

## Kết luận P0-S1

- Ranh giới đã chứng minh: **read parity 30/30 path live**; cross-auth .NET↔Rust live PASS;
  full workspace **550 PASS / 0 fail** (`wms-server --tests` 165 PASS), fmt/clippy PASS; manager PostgreSQL round-trip và desktop register-parse PASS.
- Ranh giới chưa chứng minh: production cutover của mọi write route, manager live parity,
  byte-level PDF/DOCX so với file .NET xuất.
- Hành động kế tiếp: giữ .NET làm production write owner; chuẩn bị soak/rollback và
  cutover từng slice, chưa xoá C# cho tới khi traffic production đã chuyển sang Rust.
