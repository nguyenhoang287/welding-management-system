> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Kế hoạch chuyển WMS sang Rust — Desktop trước, Server quản trị sau

**Ngày:** 24/11/2026 · **Cập nhật:** 28/11/2026
**Trạng thái (28/11/2026):** Rust-0, Rust-1, Rust-2 và Rust-2Q **đã triển khai**; Rust-3 đã có
Axum/SQLx server đọc cùng PostgreSQL, auth/session/migration/permission/audit/idempotency parity,
**/readyz + change feed keyset parity**, và một **write pilot duy nhất: Materials
create/update/delete** — chỉ mount khi `WMS_ENABLE_WRITES=true` (mặc định false). Chưa cutover
production. Rust-4 có `wms-manager` chạy được (AdminDb hai backend); Rust-5 đã bật release
profile và package riêng, chưa xoá .NET. Gates Rust xanh ngày 28/11/2026: `fmt --check`,
`check --workspace --all-targets`, `clippy -D warnings`, `cargo test --workspace` **433 test**
với `WMS_TEST_CONNECTION` trên DB dev 5433 (18 api + 5 contract + 29 core + 84 desktop +
32 manager + 87 server lib + 1 materials integration + 1 org-fence integration + 8 storage
+ 27 sync + 3 ui). Shadow/idempotency/cross-auth: **13/13 parity**, **0 diff**. CI chạy cùng
gate trên `windows-latest` với PostgreSQL 17 native.
**Phạm vi:** **không còn web app**. Chuyển desktop sang Rust, sau đó chuyển server API và hoàn thiện
ứng dụng quản lý server. Kết hợp với lộ trình QC ở
[`qc-data-control-assessment-plan.md`](./qc-data-control-assessment-plan.md).

> **Đã có trong working tree (28/11/2026):**
> - Workspace `rust/` **10 crate**: `wms-contract`, `wms-core`, `wms-api`, `wms-sync`,
>   `wms-storage`, `wms-ui`, `wms-desktop`, `wms-manager`, `wms-server`, `wms-smoke`.
>   `wms-ui` giữ design tokens/components dùng chung — desktop và manager đồng bộ style.
> - Desktop Dioxus: login, project gate, dashboard, production, weld map, **Registers**
>   (materials/drawings/welders/certificates), **QC** và **Waiting to be sent**. Mọi write
>   đi qua outbox; đã có edit/delete welder, create/edit/delete materials/drawings/
>   certificates, import/export Excel, conflict 409 "Keep mine/Use server" và cache invalidation.
>   QC có import/export, qualification-range gate, prepare/approve job và báo cáo.
> - **Server Rust — shadow read + write pilot Materials:** `wms-server` dùng chung
>   DB/migrations với .NET; auth, session rotation/reuse, permission, audit, idempotency,
>   `/healthz` + `/readyz` (SELECT 1), change feed keyset (cursor `v1|ticks|tableOrder|id`
>   đọc được cursor do .NET phát và ngược lại) đã có unit/HTTP test. Ghi production:
>   **chỉ Materials create/update/delete** (`POST /api/v1/projects/{code}/materials`,
>   `PATCH|DELETE /api/v1/materials/{id}`) mount khi `WMS_ENABLE_WRITES=true` — mặc định
>   route vắng mặt khỏi router; transaction + audit cùng transaction, idempotency scope
>   method/path/body hash/user-org, version 409, duplicate heat 422, membership 403,
>   org 404. Materials import/export và allocations **chưa** port. .NET vẫn là write
>   owner cho mọi phần còn lại.
> - **Server manager Rust:** `wms-manager` là process độc lập (Dioxus Desktop native +
>   headless CLI), có admin DB/session/audit, process/service/config/backup. `AdminDb`
>   hai backend: SQLite rollback (admin.db) hoặc PostgreSQL `admin_*` tương thích
>   WMS.Admin — chọn qua `--postgres-url` hoặc `WMS_MANAGER_DATABASE_URL`; thiếu cả
>   hai thì rơi về SQLite. PBKDF2/session tương thích .NET: session token 48-byte
>   base64url, session verification, last-SuperAdmin guard, advisory locks. Migration
>   riêng `db/migrations-admin/0002_manager_backup_history.sql` (bảng `backup_history`,
>   ledger `admin_schema_migration` — không sửa migration cũ). Members/Roles/Sessions
>   trong UI manager còn **placeholder trung thực** (hiện "chưa làm", không giả vờ).
> - **Release:** profile `release` (thin LTO, codegen-units=1, strip symbols) và script
>   `rust/scripts/build-rust-release.ps1` chỉ ghi `dist\rust\`, không đụng gói rollback .NET.
> - Smoke thật trên DB dev 5433: `wms-smoke`, `wms-register-smoke`,
>   `wms-register-write-smoke`, `wms-qc-smoke`, `wms-qc-import-smoke`, `wms-shadow-smoke`,
>   `wms-idempotency-smoke`, `wms-cross-auth-smoke`.
> - `wms-qc-import-smoke` tải template QC thật rồi upload lại đúng bytes qua multipart: chứng
>   minh client dựng boundary/body ổn định, server trả `422 + rowErrors` và không ghi gì khi
>   template còn dòng ví dụ `WM-EXAMPLE`. Unit test `wms-api` pin thêm: bytes lần gửi đầu và lần
>   refresh-retry giống nhau, cùng `Idempotency-Key`; `download_file` cũng refresh-retry bằng
>   token mới.

## 1. Quyết định và nguyên tắc

Người dùng yêu cầu chuyển phần mềm sang **Rust**, ưu tiên hoàn thiện **desktop app** trước, sau đó
hoàn thiện **ứng dụng quản lý server**. Web app/WASM/PWA bị loại khỏi phạm vi triển khai mới.

### 1.1 Chiến lược: strangler, không big-bang

Không viết lại toàn bộ WMS sang Rust trong một lần. Giữ hệ .NET hiện tại làm **hệ tham chiếu
(reference implementation)**, đưa Rust vào theo biên HTTP và từng module, rồi chuyển quyền ghi
khi bản Rust đạt parity.

```text
.NET desktop (tham chiếu tạm thời) ─┐
                                   ├─► API contract + PostgreSQL
Rust desktop ───────────────────────┘
        │
        ├─► .NET WMS.Server (giai đoạn chuyển tiếp)
        ├─► Rust WMS.Server (thay module/traffic dần)
        └─► Rust Server Manager (process độc lập)
```

Nguyên tắc bắt buộc:

- **Không web app mới:** không Dioxus Web, không WASM/PWA, không Blazor WebAssembly client.
- **Một nguồn sự thật dữ liệu:** PostgreSQL; không có database Rust riêng cho dữ liệu server.
- **Một contract:** JSON/HTTP hiện tại là biên ổn định giữa desktop và server.
- **Một luật nghiệp vụ:** port sang Rust và test đối chiếu với .NET; server Rust là chốt chặn cuối.
- **Một chủ sở hữu write tại một thời điểm:** một endpoint/entity không được đồng thời ghi bởi .NET
  và Rust ngoài chế độ shadow read-only.
- **Rollback được:** feature flag/config cho phép quay lại desktop/server .NET; dữ liệu không cần
  quay lại snapshot chỉ vì đổi binary.
- **Không tái thiết kế nghiệp vụ cùng lúc:** chốt baseline .NET theo tag/commit; mọi thay đổi QC
  phải được đưa vào baseline và compatibility test trước khi port.

### 1.2 Thứ tự ưu tiên

1. Nền Rust + desktop Dioxus + read-only parity với baseline .NET.
2. Desktop Rust ghi được các luồng hiện có, giữ cache/outbox semantics.
3. Tích hợp QC mới sau khi Domain/API QC (QC-0…QC-2) đã ổn định.
4. Rust server API thay .NET theo module.
5. Server manager/admin Rust hoàn thiện sau khi desktop/server API ổn định.
6. Tối ưu UI, mobile, tích hợp nâng cao sau nếu còn nhu cầu.

Web app hiện có chỉ còn là **legacy/archive**: không thêm tính năng, không dùng làm mục tiêu parity,
và sẽ bị xoá/archive sau khi desktop Rust cutover.

---

## 2. Kiến trúc mục tiêu

### 2.1 Cấu trúc crate/workspace — THỰC TẾ (28/11/2026)

```text
rust/                 10 crate, khớp working tree (Cargo.toml members)
  wms-contract/       DTO, enum, validation shape, API paths, error codes
  wms-core/           luật nghiệp vụ thuần, không IO/framework
  wms-api/            client HTTP, auth, idempotency, retry, typed errors
  wms-sync/           cache, outbox, change-feed cursor, resource keys
  wms-storage/        SQLite cache/outbox, secure token store abstraction
  wms-ui/             design tokens/components Dioxus dùng chung desktop + manager
  wms-desktop/        Dioxus Desktop host, window, dialogs, tray, updater
  wms-manager/        quản trị process/config/backup/admin riêng (tên thật của
                      "wms-server-manager" trong kế hoạch gốc)
  wms-server/         Axum API, SQLx repositories, migrations runner
  wms-smoke/          parity/write/QC/idempotency gates chạy HTTP thật
```

`wms-report` (report model + Excel/PDF/DOCX writers) **chưa được tạo** — báo cáo
vẫn là phần .NET chưa port; không đặt crate chỉ vì kế hoạch có tên nó.

`wms-core` không được phụ thuộc `sqlx`, `dioxus`, `reqwest` hay thư viện IO. Nó nhận dữ liệu và
trả quyết định; adapter bên ngoài thực hiện IO. Đây là ranh giới thay thế cho `WMS.Domain` hiện tại.

### 2.2 Công nghệ đề xuất

| Vùng | Lựa chọn chính | Lý do |
|---|---|---|
| Async/runtime | Tokio | Chuẩn cho server/client/background sync |
| HTTP server | Axum | Nhẹ, typed extractor, middleware rõ ràng |
| PostgreSQL | SQLx + `sqlx::query!` | SQL thuần, bind kiểu, migration/transaction |
| SQLite local | `rusqlite` hoặc SQLx SQLite | Cache/outbox; chọn một, không dùng cả hai |
| Serialization | Serde + Serde JSON | JSON ổn định; cẩn thận enum/case/date/number |
| Validation | `validator` hoặc helper nội bộ | Không để framework sinh thông điệp lệch client |
| Password | Argon2id cho hash mới; hỗ trợ PBKDF2 cũ | Không vô hiệu hoá mật khẩu đang có; rehash khi đăng nhập |
| Session/token | crate crypto đã audit (`ring`/RustCrypto) | Không tự thiết kế crypto |
| Desktop | **Dioxus Desktop** | Ứng dụng Windows bằng Rust, không cần Blazor/WPF/WASM |
| Renderer | System WebView2 do Dioxus Desktop dùng | Không phải web app; UI được render trong cửa sổ desktop |
| Excel | `rust_xlsxwriter` (ghi), `calamine` (đọc) | Phù hợp import/export; cần test template cũ |
| PDF | `printpdf` hoặc Typst engine | Chọn theo độ phức tạp báo cáo; không dùng Chromium làm runtime app |
| DOCX | `docx-rs`/OOXML helper | Cần round-trip/golden report test |
| Packaging | Dioxus/Tauri bundler tương thích hoặc WiX/NSIS | MSI/NSIS, upgrade, rollback |
| Test | `cargo test`, `insta`, `wiremock`, `testcontainers` | Unit, snapshot, HTTP contract, PostgreSQL thật |

**Không dùng Tauri làm host cho Dioxus Desktop.** Dioxus Desktop đã có cửa sổ, event loop và cầu
nối WebView riêng; thêm Tauri là hai hệ vận hành cửa sổ chồng nhau. Nếu sau này cần renderer native
không WebView, có thể đánh giá `egui`/`wgpu`, nhưng đó là một quyết định UI riêng, không phải mặc định.

Danh mục crate phải chốt version trong `Cargo.lock`, kiểm tra license/security và thử spike trước
khi đưa vào production. Không thêm dependency chỉ vì phổ biến.

### 2.3 Về việc tái sử dụng UI

- **Không thể** đưa nguyên `WPF + BlazorWebView` vào Dioxus Desktop.
- **Không thể** coi bản Blazor WebAssembly hiện tại là “desktop UI” khi web app đã bị loại bỏ.
- Giao diện Rust sẽ được viết lại theo component Dioxus, nhưng **logic client, API, cache, outbox,
  domain rules và design tokens** được port/tái sử dụng.
- .NET desktop chỉ chạy song song trong giai đoạn tham chiếu/rollback, không nhúng trong app Rust.

---

## 3. Đối chiếu hiện trạng WMS và phần cần port

| Thành phần .NET hiện tại | Tương đương Rust | Ghi chú |
|---|---|---|
| `WMS.Application` DTO/record | `wms-contract` | Giữ tên/format JSON; thay đổi contract phải version |
| `WMS.Domain` pure rules | `wms-core` | Port từng file, có test song song với C# |
| Minimal API/endpoints | Axum router/handlers | Giữ path, status, error envelope |
| Npgsql repository | SQLx repository | Giữ SQL/column names/transaction boundary |
| Migration runner + checksum | Rust migration runner | Đọc cùng `db/migrations`, ledger tương thích |
| `ApiClient` | `wms-api` | Giữ refresh, cache fallback, file download semantics |
| `SyncService`/outbox | `wms-sync` | Giữ request bytes, idempotency scope/hash, backoff |
| `SqliteLocalStore` | `wms-storage` | Có thể giữ schema SQLite; test migrate dữ liệu local |
| Blazor/Razor UI | Dioxus Desktop | Viết lại UI; không port Razor syntax |
| WPF shell | Dioxus Desktop host | Cần test DPI, placement, minimize/maximize, crash log |
| ClosedXML/QuestPDF/OpenXml | Rust writers | Khó nhất về parity template; làm sau lõi |
| `WMS.Admin` | `wms-manager` (tên kế hoạch gốc: `wms-server-manager`) | Kho tài khoản, DB và API quản trị riêng |
| PostgreSQL service control | Windows service adapter | Dùng API Windows/service manager, không shell tùy ý |

Những gì **không cần port nguyên xi**: WPF XAML, Razor component syntax, ASP.NET middleware pipeline,
Blazor circuit/antiforgery, WebAssembly/PWA host. Những gì **phải giữ tương thích**: dữ liệu, API
contract, audit semantics, phân quyền, idempotency, format báo cáo và hành vi offline hiện có.

---

## 4. Server API Rust

### 4.1 Ranh giới

Rust server đọc/ghi cùng PostgreSQL, không tạo schema riêng. Mỗi module chuyển sang Rust phải:

- Dùng cùng bảng/index/migration.
- Trả cùng HTTP status/error envelope.
- Tôn trọng `EnsureCanAccess` + permission gate tương đương.
- Ghi audit trong cùng transaction.
- Dùng cùng Idempotency-Key semantics: scope = method + path, hash body, replay đúng bytes,
  ràng buộc user/scope để không lộ response.
- Không suy luận Accept khi thiếu dữ liệu; `NotJudged` giữ nguyên.
- Hỗ trợ import all-or-nothing và row errors đúng số dòng Excel.

### 4.2 Auth/session migration

- Giữ opaque session token hiện tại trong giai đoạn chuyển tiếp; không đổi sang JWT cùng lúc.
- Đọc/ghi đúng bảng `auth_session`, hash token, refresh rotation, reuse detection, revoke.
- Hash mật khẩu dùng Argon2id; hash PBKDF2 cũ vẫn xác thực được và được rehash sau đăng nhập.
  Phải lưu/đọc version/thuật toán, không “nhận diện” bằng độ dài chuỗi.
- Test .NET login → Rust refresh và Rust login → .NET refresh trong giai đoạn song song.
- Không deploy Rust auth độc lập trước khi test hai chiều này đạt.

### 4.3 Thứ tự chuyển module

1. `healthz`, `readyz`, auth/session, `me`, project list. — **đã parity (28/11/2026)**
2. Read-only registers: drawings/materials/weld map. — **đã parity (materials/drawings;
   welders/certificates read có route)**
3. Production joints/stage events/dashboard. — **đã parity phần đọc** (dashboard +
   joint-production); write `joint_stage_event` chưa port
4. QC inspection/NDT/defect/repair/re-exam sau QC-2. — chưa có đường QC trên Rust server
5. Welders/certificates/workforce. — đọc có route; write chưa
6. Reports/import-export/blob. — chưa
7. Admin-facing project membership/role nếu thuộc API server. — chưa

Write đầu tiên được mở là **Materials create/update/delete** (§4.6) — đi đúng
trình tự "đọc trước, ghi sau".

Không chuyển module có ghi trước module đọc/parity tương ứng.

### 4.4 Shadow an toàn

- **Production shadow chỉ đọc/no-commit.** Handler Rust trong shadow không được insert/update/delete,
  không gửi notification, không ghi audit/export log.
- So JSON/status/error với .NET trên cùng DB snapshot.
- So write behavior trên **database clone cô lập** hoặc deterministic replay; không bao giờ để .NET
  và Rust cùng mutate production trong một ca test.
- Chỉ bật Rust write bằng feature flag sau khi parity test, audit và rollback đều đạt.
  Flag thực tế là `WMS_ENABLE_WRITES` và pilot hiện có là Materials (§4.6) — flag tắt
  là route vắng mặt, không phải 403.

### 4.5 Migrations

- Không sửa migration đã chạy.
- Rust runner phải đọc đúng ledger `schema_migration`, checksum algorithm và transaction behavior.
- Chỉ **một designated migrator** được chạy trên DB; bắt buộc PostgreSQL advisory lock để hai host
  không race. Không dựa vào “người vận hành nhớ không chạy đồng thời”.
- Test nâng cấp từ schema hiện tại và mọi migration QC mới; không đóng cứng ở 0009.
- `wms-manager` có ledger riêng `admin_schema_migration`, không trộn với server API.
  Migration đầu tiên của manager trên PostgreSQL là
  `db/migrations-admin/0002_manager_backup_history.sql` (bảng `backup_history`
  cho lịch sử backup — trước đây chỉ sống trong SQLite `admin.db` của manager;
  `actor_id` cố tình không khóa ngoại sang `admin_user` vì bằng chứng backup phải
  sống lâu hơn tài khoản tạo nó). `0001_admin.sql` của panel được manager **đọc
  tương thích**, không sửa file đã chạy.

### 4.6 Write pilot Materials — mode chuyển quyền ghi ĐẦU TIÊN (28/11/2026)

Mục 4.3 đặt thứ tự "không chuyển module có ghi trước module đọc" — pilot này
đi đúng trình tự đó: registers đọc đã parity, nên **Materials create/update/
delete** là module ghi đầu tiên được mở. Đây là **pilot có kiểm soát, không phải
cutover**:

- **Cổng bật:** chỉ mount khi `WMS_ENABLE_WRITES=true` (đọc từ môi trường;
  `true`/`1`/`yes` — giá trị khác, kể cả thiếu biến, giữ server read-only; gõ sai
  giá trị KHÔNG bật ghi ngầm). Mặc định route **vắng mặt khỏi router** — một
  deployment chưa qua gate parity không thể lộ route ghi bằng cách đoán URL
  (test pin: POST khi flag tắt phải `405` với `Allow: GET,HEAD`, không được chạm
  handler ghi).
- **Phạm vi:** `POST /api/v1/projects/{code}/materials`,
  `PATCH /api/v1/materials/{id}`, `DELETE /api/v1/materials/{id}` — cùng path,
  cùng envelope với .NET (§3.5 của `api-contract.md`). Chưa port: materials
  import/export, allocations. **Chỉ một write pilot** — mọi entity khác vẫn .NET
  ghi duy nhất.
- **Semantics port nguyên vẹn từ `MaterialService` + `MaterialRepository`:**
  mỗi write là MỘT transaction chứa dòng nghiệp vụ + audit (§1.9 contract);
  version client gửi lệch ⇒ `409` kèm `conflict.current`; trùng `heat_no` ⇒
  `422 unique_violation` (KHÔNG 409 — D1); caller không thuộc dự án ⇒ `403`;
  project của org khác ⇒ `404`. Idempotency scope = method + path + body hash +
  user/org.
- **Cách chạy pilot an toàn** (dev): bật flag chỉ trên bản Rust trỏ đúng DB dev:

  ```powershell
  $env:WMS_DATABASE_URL = "postgres://{{SECRET_DB_USER}}:{{SECRET_DB_PASSWORD}}@127.0.0.1:5433/wms"
  $env:WMS_ENABLE_WRITES = "true"
  cargo run --manifest-path rust/Cargo.toml -p wms-server
  ```

  Không bao giờ bật flag trên bản trỏ production trước khi parity write trên DB
  clone và rollback đều đạt (§4.4).

---

## 5. Desktop Rust — ưu tiên số một

### 5.1 Parity những gì .NET đang có

- Login/refresh/logout, session bền, khoá tài khoản, đổi mật khẩu.
- ProjectGate: chọn dự án sau đăng nhập, không auto-select.
- Dashboard/Production/WeldMap/Drawings/Materials/Welders/Certificates hiện có.
- Ghi qua client sync; offline outbox không mất khi đóng app.
- Cache chỉ fallback khi lỗi đường truyền; 403/404/500 không bị che bằng dữ liệu cũ.
- Import/export file; file picker; download có tên đúng.
- Multi-monitor DPI, window placement, minimize/maximize an toàn.
- Crash log và trạng thái renderer rõ ràng.
- Auto-update/rollback an toàn.

**QC không còn nằm ngoài parity** (cập nhật 25/11/2026): .NET đã có đủ đường vận hành QC
(18 endpoint, migration 0011–0019), nên màn QC Rust port từ màn Dioxus đã có và đã smoke
write (inspection/hold) trên API thật. Phần còn thiếu chỉ là đưa toàn bộ QC vào compatibility
test của server Rust — xem dòng Rust-3 trong bảng §1.3.

### 5.2 Offline hiện tại và local-first tùy chọn

Mặc định Rust-1/Rust-2 giữ đúng năng lực hiện tại:

- SQLite `%LOCALAPPDATA%\WMS\sync.db` chứa response cache + outbox.
- Đọc cache của màn đã mở khi mất LAN; không hứa toàn bộ dữ liệu offline.
- Ghi offline vào outbox, gửi lại khi có mạng, idempotency chống trùng.

**Local-first read model là phạm vi mới, không tự động nằm trong parity.** Nếu người dùng yêu cầu đọc
danh sách dự án/joint/dữ liệu công việc khi chưa từng mở màn hoặc offline lâu dài, phải mở một hạng
mục riêng gồm: preload selection, bảng dữ liệu local, TTL/version, quyền, change feed và dung lượng.
Quyết định này phải chốt ở Rust-0 trước khi ước tính Rust-1.

### 5.3 Local storage

- Giữ schema SQLite tương thích trong giai đoạn đầu; có migration + backup khi đổi.
- Token bảo vệ bằng Windows DPAPI/Credential Manager; không plaintext.
- Outbox lưu method/path/headers/body bytes/idempotency key/resource key/attempt/next retry.
- Resource key mang project + entity identity; không dùng bucket `:new` chung.
- Cache key theo user + path + sorted query; xoá đúng prefix khi write/import.
- Không đưa SQL/audit/permission vào UI command; mọi write nghiệp vụ đi qua `wms-api`/`wms-sync`.

### 5.4 Shell, update và rollback

- Dioxus Desktop host lo cửa sổ, dialog, tray/status, crash log.
- Update phải có **signed manifest + hash artifact**, kiểm tra server API/SQLite compatibility trước khi
  cập nhật; pause khi outbox đang gửi.
- Có đường downgrade đã test; không xoá local DB khi update.
- Không coi WebView2 runtime failure là managed exception; phải có log/khôi phục rõ ràng.

---

## 6. Server manager/admin Rust — sau desktop

### 6.1 Ranh giới bắt buộc

Đây là ứng dụng **vận hành máy chủ**, không phải module trong desktop QC:

- process riêng;
- database admin riêng (`admin_schema_migration`);
- tài khoản `admin_user` riêng, không trộn `app_user`;
- quyền panel riêng;
- audit riêng;
- API quản trị tách khỏi API nghiệp vụ;
- không reference `wms-server` như thư viện nghiệp vụ.

UI có thể dùng Dioxus Desktop; chế độ headless dùng service/process Rust. Không cần web admin.

### 6.2 Chức năng

- Start/stop/restart API server.
- Quản lý PostgreSQL Windows service; báo lỗi thiếu quyền Administrator.
- Health/dashboard CPU/RAM/disk/database/API.
- Đường dẫn binary, URL, connection/config, log path.
- Backup/restore, lịch sử backup, kiểm tra checksum.
- Tài khoản admin, phiên, phân quyền quản trị.
- Gán vai trò/quyền dự án cho `app_user` nhưng không làm nghiệp vụ QC.
- Cấu hình server có version/audit; không ghi đè im lặng.
- Guard: không tự tắt mình, không hạ SuperAdmin cuối cùng, chỉ tắt process do panel quản lý.

### 6.3 Deployment

- API server chạy được như Windows Service.
- Server manager có UI cửa sổ và headless.
- Cổng quản trị chỉ nghe địa chỉ cấu hình; VPN/HTTPS khi truy cập từ xa.
- Log rotation và quyền hạn chế.

---

## 7. Lộ trình triển khai Rust

### Rust-0 — Chốt kiến trúc và spike (3–5 ngày)

- Chốt Dioxus Desktop host, database/cache, server module đầu tiên.
- Spike Dioxus Desktop mở cửa sổ, gọi API .NET, đọc register, ghi stage event test.
- Spike Axum + SQLx trả cùng JSON/error .NET cho 2–3 endpoint read-only.
- Đo binary, build, startup, bộ nhớ, packaging.
- Chốt baseline parity tag/commit, feature flag/rollback, quyết định local-first có/không.

**Cổng:** app Rust chạy thật; JSON/status/error khớp; không ghi production.

### 1.3 Trạng thái triển khai và điều chưa được phép coi là xong

| Phần | Trạng thái 28/11/2026 | Điều kiện còn lại |
|---|---|---|
| Rust-2 Desktop | CRUD/outbox/import/export/409 conflict cho các register; smoke write đã chạy; **gói release chạy thật 25/11** (working set 35,5 MB, mở 6s không crash) | Giữ .NET làm reference |
| Rust-2Q QC | UI/contract/outbox; server QC .NET đủ 18 endpoint (import/export, qualification gate, job approval/report); smoke QC write + QC import multipart xanh | Đưa toàn bộ QC vào compatibility test của server Rust (chưa có đường QC trên Rust server) |
| Rust-3 Server API | Axum/SQLx parity đọc + change feed; auth/migration/permission/audit/idempotency có test; write theo flag: Materials, Production record, registers (welder/drawing/certificate/project) và QC evidence 9 route JSON; lookup dự án theo `code + org_id + deleted_at` trước permission gate (cross-org/missing/deleted **404**, cùng org thiếu quyền **403**); HTTP org-fence, idempotency replay, QC lifecycle/registers/production integration tests — gates xanh 29/11/2026: **433 test**, clippy `-D warnings` | Chưa cutover production; import/export Excel, allocations và 4 route file QC vẫn trả thông báo codec chưa có |
| Rust-4 Manager | `wms-manager` độc lập, admin store, headless CLI, backup/verify/restore-clone đã chạy thật trên PostgreSQL dev; **PGDATA đọc từ `--pgdata`, guard chặn cả hai chiều đã kiểm chứng**; AdminDb hai backend (SQLite rollback / PostgreSQL `admin_*` tương thích WMS.Admin), PBKDF2 + session 48-byte base64url tương thích .NET, last-SuperAdmin guard, advisory locks; migration riêng 0002 `backup_history` **đã áp thật lên DB dev** (chạy lại trả `applied=[]`; panel .NET `--migrate` xác nhận already up to date); session CLI/UI trong Windows Credential Manager; UI "Remember" dùng `CRED_PERSIST_SESSION`; `PgAdminStore` đóng runtime ngoài async context (status/migrate thoát mã 0); `ProcessState.startedAt` camelCase khớp panel | **Gap có chủ đích:** chưa có Windows Service mode; restore production/swap bị chặn; clone phải tạo trước; SQLite mirror của Members/Roles/Sessions là bản địa phương, không đồng bộ với PostgreSQL |
| Rust-5 Tối ưu/dọn nợ | Release profile + package `dist\rust\` (server 2,06 MiB · desktop 4,92 MiB · manager 4,97 MiB, build 28/11/2026); shadow 13/13 + idempotency + cross-auth; dự án dọn từ 26 GB → 4,1 GB | Đo startup/memory lặp lại trên máy đích; giữ .NET rollback |

**Chưa được phép:** để .NET và Rust cùng ghi production, xoá `pgdata-wms`, cutover write,
backup/restore production không xác nhận, hoặc xoá/archive .NET khi chưa có rollback và golden
report. Browser/WASM/PWA không được mở lại roadmap.

### Rust-1 — Nền desktop Rust (2–3 tuần)

- Workspace `wms-contract`, `wms-core`, `wms-api`, `wms-sync`, `wms-storage`.
- Port auth/project state/cache/outbox.
- Dioxus Desktop: Login, ProjectGate, Dashboard/Production read-only.
- SQLite migration tương thích; secure token storage.

**Cổng:** đăng nhập/chọn dự án/xem dashboard; restart không mất phiên/cache hiện có.

### Rust-2 — Desktop parity hiện có (3–5 tuần)

- Ghi Production, registers CRUD/import theo module hiện có.
- Idempotency/refresh/retry/resource key/cache invalidation.
- Offline cache + outbox + pending writes UI.
- File picker/export/report tối thiểu.
- Port Domain rules của các màn đã chuyển; test song song.

**Cổng:** smoke test .NET/Rust khớp; offline cache/outbox không tạo trùng/mất; rollback được.

### Rust-2Q — Tích hợp QC sau QC-2 (2–3 tuần)

- Chỉ bắt đầu khi QC-0…QC-2 chốt API/rules/migration.
- Port/viết UI Dioxus cho Joint QC, NDT, defect, repair/re-exam, hold/release.
- Đưa QC endpoints/migrations mới vào compatibility test; không giữ baseline 0009.
- Nếu QC-3 được triển khai trực tiếp trên Rust desktop thì gộp công việc này với QC-3, không làm hai lần.

**Cổng:** vòng REJ → repair → re-exam Accept → release chạy trên desktop Rust.

### Rust-3 — Server API Rust và cutover (4–8 tuần trở lên)

- Axum/SQLx, auth, migrations, permission/audit/idempotency middleware.
- Shadow read-only trên production; write parity trên DB clone.
- Chuyển write theo module bằng feature flag.
- Cutover, giữ .NET rollback một kỳ ổn định.
- Load test, backup/restore, security review.

**Cổng:** endpoint production đã chuyển hoặc ghi chú cố ý giữ .NET; desktop không cần .NET server
cho luồng chính; DB không trùng/mất.

### Rust-4 — Server manager/admin Rust (3–5 tuần)

- Dioxus Desktop admin UI + headless service.
- Admin DB/session/audit riêng.
- Process/service/config/backup/restore.
- Role/project membership.
- Guard setup/admin cuối cùng.

**Cổng:** quản trị server độc lập, không cần WMS.Admin/.NET.

**Đã kiểm chứng thật (25/11/2026):** session file có DACL `PROTECTED` chỉ một ACE
`FullControl`; `start` detached giữ server sống sau khi CLI thoát; backup `wms_test`
trên 5433 thật, `verify` khớp SHA-256; restore vào `wms_restore_smoke` tạo 47 bảng;
`restore` vào `wms`/prefix sai/backup ngoài lịch sử đều bị từ chối kèm audit.

Ba lỗi vòng đời tiến trình đã sửa và có test/kiểm chứng:
`STARTF_USESTDHANDLES` phải bật cùng handle kế thừa (nếu không, log rỗng 0 byte);
Rust mở file non-inheritable nên phải `SetHandleInformation(HANDLE_FLAG_INHERIT)`;
`process.hThread` từng bị `CloseHandle` hai lần.

**Cấu hình PGDATA là bắt buộc để guard backup có nghĩa:** PGDATA không còn
hard-code `D:\pgdata-wms` mà đọc `postgres.data_directory`, đặt qua
`config --pgdata <path>` (hoặc `--db-host/--db-port/--db-username/--db-name` cho
kết nối của `pg_dump`/`pg_restore`/`psql`). Để trống thì guard "backup phải ngoài
PGDATA" không có gì để so — trên máy chủ khác guard sẽ im lặng cho qua. Đã kiểm
chứng: config trỏ backup vào trong PGDATA bị từ chối ngay ở bước `config` và
config cũ giữ nguyên.

**Admin store hai backend + auth tương thích .NET (28/11/2026):** `AdminDb`
chạy được trên cả hai backend — SQLite rollback (`admin.db` trong data dir) và
PostgreSQL `admin_*` **tương thích WMS.Admin** (đọc được tài khoản/phiên panel
đã tạo và ngược lại). Chọn backend bằng `--postgres-url` trên CLI hoặc biến
môi trường `WMS_MANAGER_DATABASE_URL`; thiếu cả hai thì rơi về SQLite rollback.
Mật khẩu PBKDF2 xác thực chéo được với .NET; session token 48-byte base64url
cùng shape `admin_session`; session verification, guard "SuperAdmin còn hoạt
động cuối cùng không bị tắt/hạ", advisory locks chống double-migrate đã có test.

**Session CLI và vòng đời runtime (28/11/2026):** `wms-manager login` lưu phiên
trong **Windows Credential Manager** (API `CredWriteW`/`CredReadW`) — target là
`WMS.Manager.Session.<sha256(data_dir + "\0" + backend)>`, scope theo **backend +
data_dir** để hai bản cài trên cùng profile không phục hồi phiên của nhau và một
lần đổi backend không kế thừa token SQLite; **không còn session.json** (flag cũ
chỉ còn là alias ẩn tương thích). UI **"Remember this device"** dùng chính kho
này với `CRED_PERSIST_SESSION`: token chỉ sống trong phiên Windows, không persist ra
đĩa; lỗi DB tạm không xoá credential, sign-out thu hồi session DB rồi mới thử xoá
credential. Mật khẩu đọc từ `WMS_MANAGER_PASSWORD` khi
thiếu `--password` — không bao giờ bắt gõ mật khẩu vào argv/history;
`--print-token` chỉ dành cho headless client (bật nó là tắt `remember`).
`PgAdminStore` giữ tokio runtime trong `Mutex<Option<Runtime>>` và Drop đóng trên
một thread riêng **ngoài mọi async context** — trước đó drop runtime trong task
của Tokio gây panic (DNS/blocking pool còn chạy), làm CLI status/migrate thoát
khác 0; `drive_connection` phân biệt ba ngữ cảnh (multi-thread runtime → trả
worker thread, thread thường → block trực tiếp, current-thread async → lỗi rõ,
không panic). `ProcessState` serialize `startedAt` camelCase để file state đọc
được chéo với `WmsServerProcessManager` của panel — test round-trip cả hai chiều
(panel JSON ↔ manager JSON cũ `started_at_unix`).

**Migration manager đã chạy thật trên DB dev:** ledger
`admin_schema_migration` của DB dev 5433 chứa `0001_admin` +
`0002_manager_backup_history` — 0002 được áp qua Manager (không qua panel);
chạy migrate lần nữa trả `applied=[]`, và `dotnet run --project src/WMS.Admin --
--migrate` xác nhận already up to date. Migration manager trên PostgreSQL dùng
bảng `backup_history` từ `db/migrations-admin/0002_manager_backup_history.sql`
(ledger dùng chung với panel — đúng nghĩa "cùng một kho schema admin", không tạo
ledger thứ hai). UI Members/Roles/Sessions của manager còn
**placeholder trung thực** — hiện trạng thái chưa làm, không giả vờ chức năng.

**Gap còn lại (có chủ đích):** chưa có Windows Service registration/host cho manager
lẫn API; `service start/stop` chỉ điều khiển PostgreSQL service sẵn có. Mật khẩu
PostgreSQL vẫn qua `PGPASSWORD`, không lưu trong config. Restore production và live
swap **không được triển khai**. Manager UI chưa có trang quản trị Members/Roles/
Sessions hoạt động thật (placeholder) — manager KHÔNG được hứa thay toàn bộ
WMS.Admin panel; panel .NET vẫn là công cụ quản trị đầy đủ.

`pg_dump`/`pg_restore` **đã có timeout 30 phút** (25/11/2026): trước đó
`Command::status()` chờ vô hạn nên một kết nối libpq treo (server tắt giữa backup,
firewall drop, chờ lock) làm cả manager lẫn lệnh CLI của operator treo không lối
thoát. Quá hạn thì tiến trình bị kill trước khi báo lỗi — để lại một `pg_dump` đang
giữ lock trên DB mà operator vừa bỏ là tệ hơn. Có test chứng minh nhánh kill chạy
thật (dùng `ping.exe`, không dùng `timeout.exe` vì binary hệ thống bị bảo vệ).

### Rust-5 — Tối ưu và dọn nợ (1–2 tuần)

- Tối ưu binary/startup/report.
- Xoá/archive .NET không còn được gọi.
- Hoàn thiện mobile/integration nếu còn nhu cầu.

**Đã làm:** `dist\rust\` chỉ chứa server/desktop/manager + migrations, không có
credential dev; release server khởi động từ thư mục package, pass shadow 13/13,
idempotency, cross-auth. Chưa xoá/archive .NET — vẫn là write owner và rollback.

---

## 8. Tương thích và kiểm thử

### 8.1 API contract tests

- Request/response mẫu từ .NET; so status, headers quan trọng, JSON shape, error code/fieldErrors.
- So number/date/time/enum casing, `null` vs omitted, decimal precision, UTC.
- Test 400/401/403/404/409/422/500 envelope.
- Idempotency replay: cùng key/body/user trả đúng bytes; khác body/user bị chặn.

### 8.2 Database tests

- PostgreSQL thật.
- Transaction rollback, unique, FK, concurrency, audit cùng transaction.
- Migration/checksum/advisory lock.
- Đối soát counts/tổng length/defect/report trước/sau cutover.

### 8.3 Desktop tests

- App Windows thật.
- Cache/outbox offline, refresh token, queued write, permission.
- Window placement/DPI/minimize/maximize, file picker/download.
- Crash/startup/update/downgrade.

### 8.4 Golden reports

- Bộ báo cáo .NET làm expected output có cấu trúc.
- So nội dung/số liệu/sheet/page/header; không so byte thuần.
- Chuyển writer sau khi dữ liệu/công thức khớp.

---

## 9. Rủi ro riêng của việc chuyển Rust

| Rủi ro | Mức | Cách xử lý |
|---|---|---|
| Viết lại toàn bộ, mất parity | Rất cao | Strangler, baseline .NET, feature flag |
| Contract JSON lệch | Cao | Contract tests/version DTO |
| Hai server cùng ghi DB | Cao | Một write owner; shadow no-commit |
| Shadow gây side effect trùng | Cao | Production chỉ đọc; write test trên DB clone |
| Migration race | Cao | Advisory lock + designated migrator |
| Mất cache/outbox | Cao | Giữ schema, migration/backup/test upgrade |
| Token/session/auth lệch | Cao | Test .NET↔Rust, rehash PBKDF2, secure storage |
| Idempotency replay lộ user khác | Cao | Bind replay theo user/scope |
| Báo cáo khác mẫu | Cao | Golden reports |
| Dioxus Desktop khác WPF | Trung bình | Spike sớm, test window/DPI |
| Server manager quyền quá rộng | Cao | Process/DB/API riêng, least privilege |
| Local-first bị coi là miễn phí | Cao | Quyết định Rust-0, ước tính riêng |
| QC thay đổi baseline giữa lúc port | Cao | QC-2 xong trước Rust-2Q; compatibility test theo baseline mới |
| Web legacy gây phân tán | Trung bình | Không thêm tính năng; archive sau cutover |

---

## 10. Thứ tự công việc nên làm ngay

1. Chốt baseline .NET và quyết định local-first.
2. Tạo workspace Rust; spike Dioxus Desktop + Axum/SQLx.
3. Port contract/auth/project read-only/SQLite cache/outbox.
4. Port core cho Production hiện có; test song song.
5. Hoàn thiện desktop write/offline parity hiện có.
6. Hoàn tất QC-0…QC-2 rồi triển khai Rust-2Q/QC-3 trên Dioxus.
7. Chuyển server API theo module.
8. Viết server manager Rust độc lập.
9. Cutover, archive web/.NET.

Không bắt đầu server manager khi desktop chưa ghi ổn định; không mở lại web app.

### 10.1 Lệnh kiểm chứng Rust

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo check --manifest-path rust/Cargo.toml --workspace --all-targets
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
$env:WMS_TEST_CONNECTION = "Host=127.0.0.1;Port=5433;Database=wms;Username={{SECRET_DB_USER}};Password={{SECRET_DB_PASSWORD}}"
cargo test --manifest-path rust/Cargo.toml --workspace   # 433 test (28/11/2026), gồm materials + org-fence integration
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/verify-rust.ps1
```

CI (`.github/workflows/ci.yml`) chạy cùng bộ gate trên `windows-latest`; job khởi động
PostgreSQL 17 **native** vì Windows runner không hỗ trợ service container, đặt
`WMS_TEST_CONNECTION`, **fail job** nếu gated test bị skip ở discovery (không cho pass
lặng lẽ), rồi package `dist\rust\` và upload artifact `wms-rust-win-x64`.
`verify-rust.ps1` truyền `$env:WMS_TEST_CONNECTION` cho launcher, nên server Rust nó bật
dùng đúng DB mà test suite vừa dùng. Script yêu cầu `WMS_PASSWORD` cho các smoke có
xác thực — dùng tài khoản được phép, không nhúng mật khẩu vào source/package.

**Launcher package (28/11/2026):** `ConnectionString.ps1` chuyển Npgsql semicolon
sang PostgreSQL URL, mã hoá username/password/database và giữ các option tương
thích (`sslmode`, `connect_timeout`…). Thiếu username nhưng có password vẫn tạo
`:password@host` đúng; thiếu cả hai dùng integrated authentication. Test
`rust/scripts/tests/ConnectionString.Tests.ps1` chạy trong build package, gồm ký
tự URL, auth tích hợp và hai input phải bị từ chối. File helper được copy vào
`dist\rust\server\` — chỉ copy launcher mà bỏ helper là package chết lúc dot-source.

**Org fence (28/11/2026):** các endpoint project-code của Rust lookup theo
`code + org_id + deleted_at` **trước** permission gate. Cross-org/thiếu/đã xoá
trả **404**; cùng org nhưng thiếu membership/quyền trả **403**. Project list,
permission map và projectCodes bỏ qua `project_member` lệch org. .NET change feed
cũng JOIN `project` với `p.org_id = caller.OrgId`; `project.code` duy nhất toàn hệ
thống nên thiếu predicate này lộ id/timestamp của dự án org khác. HTTP integration
`org_fence.rs` + `ProjectChangesOrgScopeTests` giữ hàng rào này.

`verify-rust.ps1` build ba binary, khởi động server ẩn cửa sổ, chạy shadow + idempotency +
cross-auth smoke và package release riêng. Shadow/cross-auth smoke cần `.NET` reference 5232 và
Rust 5233 cùng DB dev 5433.

---

## 11. Câu hỏi cần người dùng chốt

1. Có cần **local-first đọc dữ liệu khi mất LAN**, hay chỉ cache màn đã mở + outbox như hiện tại?
2. Server API chuyển Rust ngay sau desktop parity, hay sau thêm một kỳ ổn định?
3. Server manager chỉ chạy Windows máy chủ, hay cần điều khiển từ xa trong LAN/VPN?
4. Có yêu cầu ký số/chữ ký điện tử pháp lý?
5. Mục tiêu installer, startup và Windows tối thiểu?
6. Duy trì .NET reference song song bao lâu để rollback/test parity?
