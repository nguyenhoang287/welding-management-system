> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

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
| field sets | `Endpoints/FieldSetEndpoints.cs` (`Program.cs:360`) | `field_sets.rs` (GET luôn mount; PUT theo flag `projects`) | shadow verified (`/field-sets/Material`) | flag (projects), DB test `import_write` | read/write contract đã verify; chưa production cutover |
| drawings | `Endpoints/DrawingsEndpoints.cs` (`Program.cs:361`) | `routes.rs:62-65,174-199` | shadow verified | flag (import) | read có thể thay |
| wps | (mới, chưa có .NET) | `routes.rs` + `wps.rs`, `registers_write/wps.rs`, desktop `wps.rs` | `read_contract` + `wps_write` PASS; verify-api đo 110 path / 149 operation | flag + module `wps` | mới, chưa cutover |
| materials | `Endpoints/MaterialsEndpoints.cs` (`Program.cs:362`) | `routes.rs:58-61,172-186` | shadow verified | flag — **pilot** | read có thể thay; write pilot |
| weld map + settings | `Endpoints/WeldMapEndpoints.cs`, `WeldMapSettingsEndpoints.cs` | `routes.rs`, `weldmap.rs::put_settings` | shadow verified (rows/batches/settings) | flag `projects` (PUT + import) | **PUT added**: `materials_write` asserts 403/200/409/validation and `project.weld_map` write; import now reads `weld_map`, không còn `field_sets` |
| production joints | `Endpoints/ProductionEndpoints.cs` | `routes.rs`, `production.rs` | shadow verified | flag | record trả đủ 7 field `MutationResult` (test `production_write`); `JointStageRules` vẫn là luật dùng chung |
| QC | `Endpoints/QcEndpoints.cs` (`Program.cs:366`) | `routes.rs:280-320`, `qc.rs` | **shadow live PASS** (inspections + holds); write gate/scope/422 + integration `qc_service` + `wms-qc-smoke` live PASS | flag + module `qc` | read/write smoke đã verify; chưa production cutover |
| QC Data Control | (mới, chưa có .NET) | `routes.rs` (GET luôn mount, PATCH theo module `qc`), `data_control.rs`, `qc_data.rs`, `qc_grid.rs` | GET 104 cột + PATCH metadata; desktop lưới nhập kiểu Excel (Enter/Tab/mũi tên, Ctrl+V dán khối TSV), đọc lại outbox để không báo "Saved" khi bị 422/409; NDT Report tách khỏi workflow, dialog 6 method ghi qua `POST /qc/inspections:record`; integration `read_contract` + `qc_service` PASS | flag + module `qc` | mới, chưa cutover |
| QC workbook grids + Weld Summary grid | (mới, chưa có .NET) | `routes.rs` (GET luôn mount), `qc_grid.rs`, desktop `qc_grid.rs` | Bốn sổ 21/31/23/36 cột đúng header workbook; 4 cột nhận dạng đóng băng, chỉ metadata được PATCH, evidence append-only; Weld Summary có toggle Grid/Board; probe API 32 dòng/kind PASS | — | mới, chưa cutover |
| QC Data Control mapping + Excel bulk entry | (mới, chưa có .NET) | `0026`–`0039`, `qc_data`, `qc_requirements`, `data_control_import`, `qc/amendment`, `changes`, `cache_keys`, manager stats | `joint`+spool canonical, %NDT numeric là nguồn số duy nhất (trigger `0039` đồng bộ mọi writer, `1`=100%), một luật Status/Error trong `wms-core`, inspector FK theo tài khoản thao tác, amend 2 bước maker-checker, export/import 104 cột metadata-only, batch PATCH, `GET /qc/orphan-joints` | migration chạy trên clone + dev, `fmt/check/clippy/test`, smoke endpoint mới | flag + module `qc` | mới, chưa cutover |
| report writers (golden) | `Features/Reports/*` | `wms-file/src/report.rs` | golden XLSX header + PDF margin 30/36 pt + DOCX page/grid/màu theo hằng số .NET | — | chưa byte-level với file do .NET xuất |
| manager (Members/Roles/Sessions) | `src/WMS.Admin/**` | `wms-manager/ui.rs`, `core/**`, `wms-core/manager/access.rs` | parity test: 9 panel permission keys + projection không lộ hash; PostgreSQL workspace round-trip PASS | n/a | Dashboard gate `dashboard.view`; ExtraArgs allow-list + redaction; audit sign-in `sign-in-failed:*`; vẫn thiếu admin role grants, dashboard stats, machine health, live parity |
| dashboard | `Endpoints/DashboardEndpoints.cs` (`Program.cs:367`) | `routes.rs:38` | shadow verified (`generatedAtUtc` bị loại khi so) | — | Rust có thể serve |
| welders | `Endpoints/WeldersEndpoints.cs` (`Program.cs:368`) | `routes.rs:66-78,203-218` | shadow verified (3 path, 2 trang); `welder_detail_contract` PASS (detail/certificates/standing/fence) | flag | read contract đã verify; write chưa cutover |
| roster export | `Endpoints/RosterExportEndpoints.cs` (`Program.cs:369`) | `register_export::export_welders` (route đã mount) | route only (chưa nằm `READ_PATHS`) | — (GET) | shape đã port theo `ExcelWriter.WriteRoster`; chưa shadow verified |
| certificates | `Endpoints/CertificatesEndpoints.cs` | `routes.rs`, `certificate_import.rs` | shadow verified | flag | import đã có gate `ManagePeople` như .NET |
| workforce | `Endpoints/WorkforceEndpoints.cs` | `routes.rs`, `workforce.rs` | **shadow live PASS**; `workforce_contract` PASS gồm CRUD/overlap/version/audit | flag | body/path lệch giờ trả 400 `validation_failed` như .NET; chưa production cutover |
| tasks | `Endpoints/TasksEndpoints.cs` (`Program.cs:372`) | `routes.rs:101-104,206-215`, `tasks.rs` | **shadow live PASS** (2 list biến thể) | flag | read đã verify; write chưa verify |
| attachments | `Endpoints/AttachmentsEndpoints.cs` (`Program.cs:373`) | `routes.rs:105-108,216-218`, `attachments.rs` | **shadow live PASS** (2 list biến thể) | flag | read đã verify; write chưa verify |
| notifications | `Endpoints/NotificationsEndpoints.cs` (`Program.cs:374`) | `routes.rs:103-106,205`, `notifications.rs` | **shadow live PASS** (2 list biến thể) | flag | read đã verify; write chưa verify |
| audit | `Endpoints/AuditEndpoints.cs` (`Program.cs:375`) | `routes.rs:89-92`, `audit.rs` | shadow verified (3 biến thể, kể cả `pageSize=0`) | append-only bởi service | Rust có thể serve |

## Ranh giới "chuyển đến đâu thì xoá C# đến đó"

**33/33 read path đã shadow live PASS ngày 30/11/2026** (`shadow.rs` READ_PATHS, .NET 5232 ↔ Rust 5233, cùng DB 5433):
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

## Cập nhật parity 30/11/2026 (đợt 2)

- Đã đóng gap write cuối của bảng: PUT /api/v1/projects/{code}/weld-map-settings (version 409, project.weld_map, gate project.edit, validation columns[i]) và nguồn settings của weld-map import. Bằng chứng: cargo test -p wms-server --test materials_write với WMS_TEST_CONNECTION.
- POST /certificates:import giờ chặn Operator bằng ManagePeople; mọi import POST từ chối file rỗng bằng cùng field/message .NET (QC dùng "Attach the QC workbook.").
- Record joint-production trả đủ 7 field MutationResult; workforce body/path mismatch trả 400 validation_failed; assertion test được cập nhật theo .NET.
- Report: header XLSX production khớp row 1-5 (có Ngày xuất, drawing A5 / stage B5, hết panic stage-only); counter QC theo từng format (XLSX "Lỗi", PDF/DOCX "Số lỗi") và bỏ counter line nhân đôi. Chưa có byte-level diff với file .NET xuất.
- Manager: dashboard.view được dùng đúng; ExtraArgs chỉ cho --urls/--environment/--contentroot (giá trị đỏ trong UI/audit); failed sign-in ghi prefix sign-in-failed:* trên cả hai backend. Các gap lớn (admin role grants, dashboard stats/14-day series, machine health, setup wizard, service mode) vẫn mở — xem plan Phase 4.

## Wire parity: UTC fractional zeroes (đợt 2)

Shadow ban đầu lệch 1/30 path (QC inspections) chỉ vì timestamp: .NET ghi
`06:02:55.08338Z`, Rust ghi `06:02:55.083380Z` — cùng instant, khác bytes.
Đã thêm `wms-contract::time` (dùng chung với serializer có sẵn của users/workforce)
và áp cho các field `DateTime<Utc>` trên wire DTO. Chạy lại `wms-shadow-smoke`
trên .NET 5232 ↔ Rust 5234 cùng DB: **TOTAL 0 / 30**. Cross-auth, idempotency và
QC smoke cũng PASS sau khi rebuild.

## Đợt 3 — auth split-brain & P4-S5 (30/11/2026)

Auth (P2-S6a/S6b, partial): Rust giờ ghi audit sign-in, sign-in-failed:*, sign-out với đủ cột diff_json='{}'/actor (trước đó INSERT thiếu diff_json nên mọi lần thất bại bị nuốt); countdown lockout dùng ceil như .NET; refresh giữ device_label và xét revoked trước expired; reuse có tracing::warn. .NET được thêm SessionRepository.TouchLastUsed gọi từ ResolveAsync + guard is_active/org — hai host giờ cùng đẩy last_used_at trên một dòng chia sẻ. Bằng chứng: users_contract (assert 1 audit row, diff '{}', unknown name không có row), auth::tests (ceil), dotnet test AccountServiceTests 29/29 PASS. Chưa xử lý: self-guard (Rust chặt hơn .NET — cần chốt làm chuẩn), rehash-on-sign-in, đồng nhất cột updated_by. Shadow vẫn normalize lastUsedAt vì hai host ghi ở hai thời điểm khác nhau trong cùng một request.

Manager P4-S5 (partial): thêm pure rules zero_fill (oldest-first như StatsRepository.Daily), cpu_percent (>200 ms, clamp 0..100), gib, disk_percent trong wms-core. platform::machine_health giờ gọi GetSystemTimes (hai mẫu) và liệt kê ổ cứng DRIVE_FIXED qua GetDiskFreeSpaceExW; UI dashboard hiển thị CPU/RAM/ổ đầu tiên sau 2 mẫu cách 300 ms. Chưa có 10 counter SQL + 3 biểu đồ 14 ngày + bảng active projects từ StatsRepository.

Manager P4-S4 (rules only): thêm grants_changed và can_grant_superadmin vào wms-core với vector test. Backend CRUD grant, CLI và UI vẫn chưa làm.

Gate đợt 3→7: fmt/check/clippy PASS; cargo test --workspace 564 PASS / 0 fail (manager 49); live smoke 30/30 + cross-auth/idempotency/QC PASS trên binary server cuối. Chưa cutover production / archive C#.

## Đợt 4 — fresh permission fence (30/11/2026)

Backend panel giờ re-read cờ SuperAdmin và union grant keys từ CSDL trên MỖI request (verify_session_live trong core/postgres.rs và core/sqlite.rs), thay vì tin cờ trong session struct. Đây là phần P4-S4 quan trọng nhất: một lần thu quyền có hiệu lực ngay cả khi UI signal perms cũ. Vẫn chưa có grant CRUD/CLI/UI, nên chưa thể tạo admin phi-SuperAdmin từ Rust.

## Đợt 5 — panel grant CRUD (30/11/2026)

P4-S4 giờ có backend + CLI + UI: AdminDb.admin_roles/admin_grants/set_admin_grants trên cả SQLite và PostgreSQL; SQL thay thế role/direct trong MỘT transaction, lọc key qua catalogue 11 của wms-core, ghi audit admin.update detail dạng JSON object (PostgreSQL dùng $4::jsonb, không phải to_jsonb), và revoke session target với reason 'Revoked'. CLI: wms-manager admins roles|grants|set-grants. UI: nút "Grants…" mở dialog checkbox role + panel permission (nhãn tiếng Việt), lưu qua handler dùng chung. Test SQLite: admin_grants_replace_roles_and_direct_keys_and_revoke_sessions PASS (unknown key bị bỏ, token cũ chết, token mới thấy grant qua fresh fence).

## Đợt 6 — dashboard stats backend (30/11/2026)

P4-S5 giờ có AdminDb::stats trên CẢ HAI backend: 10 counter tách biệt (mỗi bảng lỗi chỉ làm một card unavailable), 3 chuỗi 14 ngày zero-filled oldest-first qua wms_core::zero_fill (anchor ngày LOCAL), active projects, recent failed sign-ins (loc "sign-in-failed:%"). PostgreSQL dùng SQL của StatsRepository; SQLite rollback báo rõ bảng nào thiếu thay vì trả số 0 giả. UI dashboard đã có 4 counter + tổng 3 chuỗi + danh sách unavailable. Chưa có biểu đồ SVG/active-project table đầy đủ như .NET TrendChart.

## Đợt 7 — audit paging & rehash (30/11/2026)

- Panel audit: AdminDb.admin_audit_page(actor_id, q, page, size) trên cả hai backend, lọc actor/action/target/actor_name, trả total/page_count; UI có ô tìm + nút Trước/Sau. Test SQLite admin_audit_page_filters_and_pages_with_count PASS.
- Rehash-on-sign-in: Rust API và .NET API cùng nâng hash PBKDF2 cũ lên DEFAULT_ITERATIONS trong MỘT UPDATE với việc xoá lockout; Rust cũng ghi updated_at như UserRepository.RecordSuccessfulSignIn. dotnet build WMS.Server 0 warning/0 error; test users_contract đang chạy lại.

## Đợt 8 — byte-level golden XLSX (30/11/2026)

5 template export (materials, drawings, certificates, joint-stages, QC register)
đã so normalized .NET ↔ Rust: cell address/type/value, frozen pane, 2-sheet QC,
column width (sai 0.0003 do làm tròn giữa ClosedXML và rust_xlsxwriter, nằm trong
ngưỡng 0.001 của script). Golden .NET lưu tại rust/wms-file/tests/golden/dotnet;
script scripts/verify-report-golden.py trả "GOLDEN OK: 5 template exports match".
Rust writer có GridStyle (typed date/number, freeze header, autofit min clamp),
template lấy đúng giá trị/example của .NET, drawings kể cả custom field "Mã PA".
Chưa byte-level cho PDF/DOCX report (mới so magic bytes/cấu trúc).

## Đợt 9 — PDF glyph parity & workforce lever (30/11/2026)

- PDF: thay font nhúng WMS-Sans bằng subset Lato Regular (OFL) có U+1EA0–U+1EFF; scripts/verify-doc-golden.py giờ so cả PDF (NFKD + normalize timestamp) → DOC/DOCX GOLDEN OK cho production + QC. Đây là nguyên nhân thật của lệch trích xuất text, không phải printpdf ToUnicode API.
- Self-guard: đưa rule CanWeakenSelf vào WMS.Domain và wms-core; cả .NET API và Rust API cùng từ chối tự hạ quyền dù còn Admin khác. dotnet AccountServiceTests 30/30 PASS; wms-core rule test PASS.
- Phát hiện và sửa WORKFORCE rollback lever no-op: employment/availability/training trước đó nằm dưới REGISTERS. Test write_modules::workforce_flag_removes_only_the_workforce_routes PASS (405 khi tắt workforce, register route vẫn 401).

## Đợt 10 — shadow coverage & safeguards (30/11/2026)

- Shadow thêm field-sets GET: TOTAL 0/33 (chạy thật .NET 5232 ↔ Rust 5234).
- Sửa WORKFORCE rollback lever no-op: employment/availability/training tách khỏi REGISTERS, flag workforce giờ thực sự gỡ POST verb (405) trong khi GET vẫn còn. Test write_modules PASS.
- Export-log cho production report có test bật/tắt flag: shadow no-commit, bật thì đúng 1 export_log + 1 audit row. Test production_write PASS.

## Đợt 11 — P5 gate gaps: endpoint parity, import write-tests, rule divergences (30/11/2026)

- **2 endpoint .NET bị thiếu ở Rust đã port**: `GET /api/v1/drawings/{id}` (org fence → DrawingView) và `GET /api/v1/projects/{code}/joint-production/events` (ProductionView + weld-map 404). Shadow nâng lên **0/33** chạy thật .NET 5232 ↔ Rust 5234.
- **6 route import + PUT field-sets có test DB-gated** (`rust/wms-server/tests/import_write.rs`): scratch DB + migration thật + multipart thật + template do chính server xuất. Kiểm tra rowCount/rows và số dòng trong DB.
- Sửa 3 lỗi thật phát hiện bởi test mới: (1) `wms-file::cell_text` trả serial Excel `46037` thay vì `2026-01-15` ⇒ import template của chính Rust bị 422; (2) certificate import so tên sau chuẩn hoá, trong khi .NET so tên thô không phân biệt hoa/thường ⇒ template bị 422; (3) weld-map import dùng tên field làm tên cột SQL `afcdrawingno` ⇒ 500; giờ có mapping `wms_core::project_control::db_column` và custom field đi `extra_json`.
- **QAC mapping revision**: thay literal `"weldmap-v1"` bằng pure rule `wms_core::project_control::weldmap_default_revision()`; khớp `map-a4ebe409d742` lấy từ batch do .NET ghi.
- **Divergence rule**: `PasswordRules.Validate` giờ đúng `Length` UTF-16, chỉ min 8, không cap 256 (cả `wms-core` và `wms-manager`); `TaskDueRules` chặn `2026-9-26` như `TryParseExact("yyyy-MM-dd")`. Có unit test cho cả hai.
- Chưa đóng: manager UI thiếu 3 chart/5 counter/2 table, reset/unlock admin, điều khiển PG service, tab Members-theo-user, filter entity trên Audit; đây là gap sản phẩm riêng, không chặn API cutover nhưng cần chốt trước khi coi P4 hoàn tất.

## Đợt 12 — manager parity (01/12/2026)

Đóng nốt gap UI manager so với WMS.Admin: dashboard 3 trend chart + 6 counter + 2 bảng + meter,
reset/unlock/sửa display name admin (audit + revoke session, test SQLite), điều khiển dịch vụ
PostgreSQL với `SERVERS_CONTROL` + audit, refresh 15s, tab Members theo người dùng, filter entity
và Enter-to-search trên app audit, MyAccount identity + nhóm quyền tiếng Việt, refresh perm mỗi
route change. Gate: 569 PASS / 0 fail. Xem `docs/p5-manager-parity.md`.

## Đợt 13 — catalogue route + đo lại bề mặt API (02/12/2026)

**Vấn đề phát hiện:** `scripts/verify-api.py` — gate được `AGENTS.md` liệt kê — chạy trên
server Rust thì chết ngay ở bước đầu: `FAILED: /openapi/v1.json answered 404`. Server .NET
có phục vụ tài liệu này; server Rust không. Gate chết mà không ai biết, vì CI không hề
chạy Python.

**Đã làm:**

- Module mới `rust/wms-server/src/openapi.rs` phục vụ `GET /openapi/v1.json`. Metadata
  (tag, summary, operationId, parameter, request schema) lấy từ catalogue .NET đã thu
  (`tests/golden/openapi.json`); danh sách operation **đang mount** parse từ `routes.rs`
  lúc compile (`include_str!`), nên catalogue không bao giờ lệch router. Build FAIL nếu
  parse không ra route nào — một router không còn giống router không được âm thầm phát
  catalogue rỗng.
- Catalogue **thu hẹp theo `WMS_WRITE_MODULES`**: nó mô tả đúng instance này đang
  mount, nên probe đồng ý với router thay vì đi tìm route đã bị tắt.
- `scripts/verify-api.py`: `/openapi/v1.json` vào danh sách route anonymous.
- CI: thêm step `every route answers` — dựng server thật (read-only) trên PostgreSQL 17
  rồi gọi `verify-api.py`; route trả 500, hoặc route bảo vệ trả 200 cho người lạ, là
  fail build.
- Integration test `the_published_catalogue_describes_only_routes_the_router_answers`
  (`tests/company_crud.rs`): gọi MỌI operation catalogue trong router và chỉ ra 404.

**Đo lại bề mặt API (probe 192 endpoint trong `docs/api-contract.md` §6):**

| | Đo được |
|---|---|
| Operation catalogue của .NET | 109 |
| Operation Rust phục vụ | **109** |
| Regression (route .NET có, Rust mất) | **0** |
| Route Rust có thêm | 4 (`GET /healthz`, `GET /readyz`, `GET /api/v1/users/{id}`, và các action `{tail}`) |
| Endpoint contract chưa có route | **83** (contract-only; .NET cũng chưa bao giờ có) |
| Lỗi 500 khi probe | 0 |

Chi tiết theo nhóm: `docs/api-contract.md` §6 (bảng "Đã phục vụ / Contract-only").

**Đồng thời:** `wms-server --bootstrap-admin` tạo tài khoản app đầu tiên trên DB trống,
và `wms.ps1` gom các bước setup về một entry point (`doctor` / `db` / `migrate` / `up` /
`down` / `seed` / `test`).

**Sửa thêm phát hiện khi làm việc này:**

- `build-rust-release.ps1`, `verify-rust.ps1` và `wms.ps1` hardcode `rust\target`,
  nên hỏng ngay khi build ngoài repo đúng như `AGENTS.md` yêu cầu (`CARGO_TARGET_DIR` ngoài
  repo). Cả ba giờ đọc `CARGO_TARGET_DIR`, mặc định vẫn là `rust\target`.
- `docs/admin-panel.md` còn lệnh `dotnet run`/`dotnet test` đã chết; đã đổi sang lệnh
  Rust thật (`wms-manager setup`, `cargo test`).

## Đợt 14 — bàn giao hai phe cho pipeline mối hàn (02/12/2026)

**Vấn đề:** pipeline cũ có một người ghi. Ai giữ `production.edit` cũng ghi thẳng
`Passed/Failed` ở bước hiện tại, nên "QC nghiệm thu" chỉ là tên quyền, không phải sự kiện.
Construction và QC dùng chung một tài khoản thì không có kiểm soát nào cả.

**Đã làm:**

- Migration `0023_weld_pipeline_handshake.sql`: `status` nhận `Submitted`; `stage` nhận
  `DimensionAfterWelding` (mã `Dimension` giữ nguyên cho dữ liệu cũ); gán
  `production.submit` / `production.judge` cho vai trò seed. `production.edit` thành
  **reserved** trong catalogue code — dữ liệu gán cũ vẫn còn nhưng không còn hiệu lực.
- `wms-core`: `StageOwner`, `StageState`, `JointFlow`, `derive_flow`, `can_submit`,
  `can_judge`, `owner`, `judged`, `rework_target`. Bước hiện tại và người giữ suy dẫn
  mỗi lần đọc; không lưu trạng thái thứ hai.
- Pipeline 7 bước: `Cutting → Dimension (Dim Before Welding) → FitUp → Welding → Visual →
  NDT → DimensionAfterWelding (Dim After Welding)`. `Welding` không có verdict riêng:
  `Submitted(Welding)` tự đưa sang `Visual`.
- ACC mới chuyển bước. REJ đưa mối hàn về bước trước (`rework_target`); riêng Visual giữ
  Visual. Sau khi bước trước Passed lại, mối hàn quay lại bước bị REJ để làm/kiểm lại.
- `:record` nhận cả ba status, chọn quyền theo status (`Submitted` ⇒ submit,
  `Passed/Failed` ⇒ judge). Thêm `:submit-batch` cho "Bắt đầu gia công" trên một lựa chọn:
  một transaction, dòng sai bước vào `skipped`, tối đa 500 dòng.
- Desktop: dialog hiện có thêm nút **Submit for QC** khi bước đang là lượt của Construction;
  optimistic update dùng `derive_flow_states` và `lastEventId`.

**Đo được:**

| | Trước | Sau |
|---|---|---|
| Bước pipeline | 6 | **7** |
| Trạng thái mỗi bước | 2 (`Passed/Failed`) | **3** (`Submitted/Passed/Failed`) |
| Endpoint phục vụ | 109 | **110** (`+ :submit-batch`) |
| Test `wms-core` | 155 | **164** (+9 luật suy dẫn) |
| Test workspace | 584 | **593** (+9 luật suy dẫn) |

**S2 (cùng đợt):** `GET …/weld-summary` — 4 query/project, suy dẫn từ cùng `derive_flow` + bảng QC;
desktop gom thành 3 mục nav (Weld Map / Weld Production Control / Weld Summary), màn QC chi tiết
mở từ nút trên board. Cache invalidate prefix `weld-summary` cho mọi ghi pipeline/QC.
Endpoint phục vụ 110 → **111**; contract 193 → **194**. Test không đổi (bổ sung assertion vào
`read_contract`, không thêm hàm test).

**S3 + S4 (cùng đợt):** `0024_ndt_request.sql` (thêm PAUT vào 2 CHECK, bảng `qc_ndt_request`,
FK `qc_inspection.ndt_request_id`). Endpoint `:submit-batch` → `POST/GET /ndt-requests`,
`GET /ndt-requests/{id}/export`, `POST /ndt-requests/{id}/apply`, `GET /weld-summary:report`.
Export Request chính là workbook import QC — nhà thầu điền Result/ReportNo rồi trả lại.
PAUT vào catalogue contract/core/server; `InspectionMethods::ALL` 8 → 9.
Desktop: màn NDT requests mở từ nút trên board (chọn lô → tạo Request → xuất → nhập → apply),
và 3 nút xuất báo cáo trên Weld Summary.
Test: `ndt_request` integration (tạo → export PK zip → apply 422 khi Pending → ghi result →
apply 200 → verdict Passed). Gate: 593 → **594 PASS**. Endpoint phục vụ 111 → **117**;
contract 194 → **200**.

**Bằng chứng:** `cargo test -p wms-core` 164 PASS; `production_write` integration
(submit → 403 cho tài khoản chỉ có submit → QC pass → batch skip) chạy trên scratch DB.
