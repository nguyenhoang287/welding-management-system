> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Kế hoạch triển khai chi tiết — WMS Platform

**Ngày:** 22/10/2026 · **Trạng thái:** WAVE 0 + WAVE 1 ĐÓNG (24/10/2026) · **Phạm vi:** tới hết Wave 4
**Cập nhật 24/10/2026 — dự án độc lập, desktop trước:** repo này tự chứa (không tham chiếu
repo ngoài; tài liệu kiến trúc/phạm vi cũ đã ngừng dùng, nội dung cần thiết nằm ở
`api-contract.md` và `db/README.md`). Ưu tiên **desktop trước** — web trên máy trạm văn
phòng là client chính; client Android để sau, gọi cùng server và cùng API contract.
Quyết định này **hoãn Wave 3** và trả lời câu hỏi mở 🔴 1 (§9).
**Kế hoạch desktop (24/10/2026):** "desktop" cụ thể hoá thành **chương trình Windows thật**
— WPF + BlazorWebView, dùng lại toàn bộ UI web qua một RCL dùng chung. Là **Wave 2D**
(§4b), chi tiết kỹ thuật ở [`desktop-plan.md`](./desktop-plan.md). Client WASM giữ nguyên,
thành host thứ hai của cùng thư viện UI.
**Hợp đồng API:** [`api-contract.md`](./api-contract.md) · **Schema:** [`../db/README.md`](../db/README.md)

## 0. Cách đọc

Mỗi việc có **mã** (`W<số>-<số>`), **file** nó đụng tới, và **"xong khi"** — một điều kiện
kiểm được, không phải "đã làm xong". Việc chưa xong giữ nguyên trạng thái cột **Trạng thái**.

| Ký hiệu | Nghĩa |
|---|---|
| ✅ | Xong, đã kiểm chứng |
| ▶ | Đang làm |
| ○ | Chưa làm |
| 🔒 | Bị chặn bởi việc khác hoặc bởi quyết định của người dùng |

**Quy tắc cổng phase (giữ từ `plan-platform-v2` §6 R1):** *cấm GĐ sau trước khi GĐ trước
dùng thật 1 tuần.* Mỗi wave ở dưới có một **Cổng** — đạt cổng thì mới sang wave kế.

---

## 1. Bản đồ phụ thuộc

```
W0 (nền) ──▶ W1 (server lõi + hồ sơ thợ) ──▶ W2 (8 nhóm còn lại) ──▶ W3 (web PWA) ──▶ W4 (cutover)
   │                │                            │                       │               │
   │                └──▶ W1c: luật mới cho 9 bảng mới ◀──┘                │               │
   │                                                                          │               │
   └──────────────────▶ CI có PostgreSQL thật ─────────────────────────────▶┘               │
                                                                                              │
                                                              thư CNTT ─────────────────────▶┘
```

**Đường găng dài nhất không phải code:** CNTT (máy chủ, VPN, OIDC). Phải gửi thư ngay ở
Wave 0 — nó quyết định khi nào Wave 1 có thể chạy thật.

**W3 hoãn (24/10/2026):** desktop đi trước — W1 + W2 là phần việc desktop và giữ nguyên
tất cả ưu tiên. Wave 3 (PWA/Android) chỉ mở lại khi desktop đã bàn giao cho người dùng thật.

**Wave 2D (24/10/2026):** "desktop" nay là **app Windows Blazor Hybrid** — tách UI web vào
RCL `WMS.Web.UI` dùng chung cho trình duyệt + exe desktop (`WMS.Desktop`). Chạy **song song
Wave 2** (không đụng file server/domain/schema); **phải xong trước Cổng Wave 4** — cutover
thay app cũ bằng chương trình Windows mới thì trước hết phải có chương trình Windows mới.
Chi tiết: [`desktop-plan.md`](./desktop-plan.md).

---

## 2. WAVE 0 — Nền tảng

| Mã | Việc | File | Xong khi | Trạng thái |
|---|---|---|---|---|
| W0-01 | Repo mới, solution, `Directory.Build.props` / `Directory.Packages.props` | `WMS.sln`, props | `dotnet build` 0 lỗi | ✅ |
| W0-02 | Copy `WMS.Domain` **nguyên vẹn** (39 file) + `WMS.Application` (8) | `src/WMS.Domain`, `src/WMS.Application` | 395/395 domain test xanh, **không sửa 1 dòng luật nào** | ✅ |
| W0-03 | `WMS.Server` — ASP.NET Core, `/healthz` `/readyz` `/whoami` | `src/WMS.Server/Program.cs` | server chạy, `/healthz` → 200 | ✅ |
| W0-04 | `WMS.Web` — Blazor WASM **PWA** (manifest + service worker + icon 512) | `src/WMS.Web` | build xanh, có `manifest.webmanifest` + `service-worker.js` | ✅ |
| W0-05 | **Schema PostgreSQL 42 bảng** sinh từ schema SQLite cũ | `db/migrations/0001_initial.sql` | 42 bảng, 196 FK, không mất cột nào (diff tự động với 4 file DDL cũ) | ✅ |
| W0-06 | Bản đồ schema cũ → mới | `db/README.md` | 44 bảng (42 của `0001` + 2 hạ tầng của `0002_auth.sql`), 26/26 CHECK khớp, 9 câu hỏi mở ghi rõ | ✅ |
| W0-07 | **Hợp đồng API** 132 endpoint, 2 mô hình ghi, hợp đồng PWA | `docs/api-contract.md` | 83 path, 9 nhóm, mỗi endpoint truy vết về 1 bảng | ✅ |
| W0-08 | **Migration runner** — SQL thuần + ledger `schema_migration` + checksum | `src/WMS.Server/Migrations/` | 8/8 test xanh; file `0001` **embed** trong assembly; file đã chạy mà bị sửa ⇒ từ chối chạy lại | ✅ |
| W0-09 | **CI** với PostgreSQL thật (service container) | `.github/workflows/ci.yml` | pipeline chạy schema lên PG 16, chạy lại phải idempotent, đếm **47** bảng trong `information_schema` (42 của `0001` + 2 của `0002_auth.sql` + 2 của `0003_blob.sql` + bảng ledger `schema_migration`) | ▶ remote GitHub đã tạo (24/10/2026); pipeline chạy từ lần push đầu tiên. Số bảng đã kiểm chứng **bằng thực chạy cục bộ**: 47 đúng (con 46 cũ là suy diễn, chưa từng chạy). Job `build-and-test` có PostgreSQL service + `WMS_TEST_CONNECTION` ⇒ 138 test server (gồm 23 test SQL tích hợp + 23 test HTTP) chạy ở đó |
| W0-10 | Viết lại test kiến trúc cho layering mới | `tests/WMS.Domain.Tests/Architecture/DependencyDirectionTests.cs` | Domain không reference; Server không reference Web; Web không reference Server | ✅ |
| W0-11 | Gỡ dùng dẫn của template (Counter/Weather/UnitTest1) | `src/WMS.Web/Pages`, tests | không còn màn demo | ✅ |
| W0-12 | **Design token từ Figma → CSS custom properties**; gỡ bootstrap | `src/WMS.Web/wwwroot/css/tokens.css` | token `Palette/*` của `variables-2026-09-17.json` thành biến CSS; app không còn kéo bootstrap | ✅ **8.28 MB** bootstrap đã gỡ. `tokens.css` có 50+ biến (mặt phẳng, thương hiệu, điều hướng, nguy hiểm, **6 trạng thái** mỗi cái 3 sắc độ, thang khoảng cách). `app.css` viết lại theo token. Sidebar đổi từ gradient tối của template sang nền sáng `#F5F7F9` — gradient tối trái với palette |
| W0-13 | `scripts/dev-fast` (build · test · run) | `scripts/dev-fast.ps1` | 1 lệnh chạy cả 3 | ✅ script dựng server (chờ `/healthz` trả 200 rồi mới bật client), bật web client, mở trình duyệt; Ctrl+C dừng cả hai |
| W0-14 | `git init` + commit đầu | — | commit đầu tiên có đủ: domain, schema, API contract | ✅ 178 file, 8 commit |

**Cổng Wave 0:** CI xanh (kể cả job schema trên PostgreSQL thật) · `WMS.Domain` không đổi 1 dòng · migration chạy lại idempotent.

> **Còn thiếu, cần người dùng/CNTT:** 9 câu hỏi mở ở `db/README.md` §9 và Q1–Q9 ở plan §6.
> Ba câu **chặn** việc viết code: (1) RBAC mở ra thế nào khi chuyển OIDC ·
> (2) tập `status` của `itp_document`/`itp_line`/`milestone` ·
> (3) `updated_at` do trigger của DB hay app tự set.

---

## 3. WAVE 1 — Server lõi + nhóm hồ sơ thợ (10 bảng)

| Mã | Việc | File | Xong khi | Trạng thái |
|---|---|---|---|---|
| W1-01 | Tầng SQL trung lập engine trên `Npgsql` | `src/WMS.Server/Data/Db.cs` | `Run`/`Rows`/`Scalar`/`InTransaction`; **không** đụng `Npgsql` ở tầng service | ✅ `Db.cs` (395 dòng) + `RowMapper.cs` (253 dòng): bind đúng kiểu, `DateTime` **Unspecified bị từ chối** (không đoán offset), mọi lỗi ép kiểu có tên cột **và tên bảng** |
| W1-02 | Ánh xạ dòng → record (không chứa luật) | `src/WMS.Server/Data/RowMapper.cs` | map `DataRow` → record; không có `if` nghiệp vụ nào | ✅ gộp vào W1-01 |
| W1-03 | **Optimistic concurrency** | `src/WMS.Server/Features/ConflictFactory.cs` | `UPDATE … WHERE id=? AND version=?` ⇒ 0 dòng ⇒ `409` kèm trạng thái server + ai sửa lúc nào | ✅ `Concurrency.UpdateWithVersion` (nối `WHERE … AND version` **tự động**, không repository nào quên được) + `ConflictFactory` — **một chỗ duy nhất** dựng 409, vì 409 dựng ở nhiều nơi là 409 dựng hơi khác nhau ở mỗi nơi. 409 mang **dòng hiện tại đầy đủ** + **tên người sửa** |
| W1-04 | Envelope lỗi theo `MutationResult<T>` của `WMS.Application` | `src/WMS.Server/Errors/ApiException.cs` | 13 mã lỗi của api-contract §1.6; `409` **chỉ** dành cho lệch `version` | ✅ envelope `{ error: { code, message, fieldErrors } }` + lỗi có kiểu; **đóng 24/10/2026:** `idempotency_key_reuse` tách khỏi `conflict` (§1.7); 405/415 của framework đi vào envelope qua `UseStatusCodePages` (Allow header do Kestrel phát); `unique_violation` 422 đồng bộ PeopleService với workforce (trước đây trả 400); `PostgresException` → 500 `internal_error` thay vì đội lốt 503 `database_unavailable` — lỗi SQL là bug, không phải sự cố. Các mã chỉ phát sinh ở Wave 2 (`import_failed`, `payload_too_large`, `rate_limited`) gắn khi endpoint của chúng ra đời |
| W1-05 | Xác thực: **tài khoản nội bộ** + OIDC + Windows Authentication (Negotiate) | `src/WMS.Server/Auth/`, `src/WMS.Server/Features/Accounts/` | `/api/v1/me` trả user + vai trò + dự án được phép | ✅ **phương thức `Password`** — `AccountService` (đăng nhập, khoá 5 lần/60 giây, vô hiệu tài khoản, đổi mật khẩu ⇒ thu hồi mọi phiên, phát hiện dùng lại refresh token), `auth_session`/`project_access` (migration `0002_auth.sql`), 34 test. OIDC + Negotiate theo **W1-14 đã chuyển sang Wave 4** — desktop dùng mật khẩu nội bộ |
| W1-06 | `Idempotency-Key` | `src/WMS.Server/Auth/IdempotencyMiddleware.cs`, `src/WMS.Server/Data/Repositories/IdempotencyStore.cs` | gửi lại cùng key ⇒ **cùng response**, không tạo dòng trùng | ✅ `IdempotencyMiddleware` + `IdempotencyStore` (bảng `idempotency_record` **đã có sẵn** trong `0001`). Dòng được ghi **TRƯỚC** khi làm việc (ghi sau thì không chặn được request thứ hai tới trong lúc request thứ nhất còn chạy) · key ≠ UUID ⇒ từ chối · cùng key + **khác** nội dung ⇒ `409` · request chết giữa chừng ⇒ **thả key**. Client giữ **một key cho cả form** ⇒ bấm Save hai lần chỉ ghi một lần. 12 test (6 unit + 6 tích hợp) |
| W1-07 | Repository 10 bảng công ty | `src/WMS.Server/Data/Repositories/` | `welder` `certificate` `attachment` `supplier` `welder_employment` `availability_block` `training_record` `task` `notification_history` `audit_log` | ✅ **xong 10/10 bảng** — `WelderRepository` (330) · `CertificateRepository` (603) · `SupplierRepository` (283) · `AttachmentRepository` (204) · `EmploymentRepository` (207) · `AvailabilityRepository` (220) · `TrainingRepository` (203) · `TaskRepository` (269) · `NotificationRepository` (234) · `AuditRepository` (220) + `Concurrency.cs` (248) + `PagedResult.cs`. **Mỗi bảng có interface** ⇒ luật test được không cần DB. `notification_history` + `audit_log` là **append-only**: chỉ `Insert`, **không** `Update`/`SoftDelete` |
| W1-08 | Endpoint nhóm 1 | `src/WMS.Server/Endpoints/WeldersEndpoints.cs`, `CertificatesEndpoints.cs`, `SuppliersEndpoints.cs` | theo api-contract §3.1; **409** khi lệch version; **422** khi vi phạm luật | ✅ **xong phần nhóm 1** — 9 endpoint (`/welders`, `/welders/{id}/certificates`, `/certificates`, `/certificates/{id}/standing`, `/suppliers`). Lệnh ghi trả envelope `MutationResult`; từ chối trả envelope lỗi §1.6. Mọi tham số `[FromBody]`/`[FromServices]` tường minh — minimal API **không** suy luận body cho `DELETE` |
| W1-11 | Test tích hợp trên PostgreSQL thật | `tests/WMS.Server.Tests/Integration/` | CI chạy; mỗi endpoint có ≥1 test; 409/422/404 đúng mã | ✅ **đóng 24/10/2026 — 138 test server, 0 skip khi có DB:** **23 test tích hợp SQL** (migration + repository + idempotency store) và **23 test HTTP mới** (`tests/WMS.Server.Tests/Api/` — WebApplicationFactory host server trong tiến trình, mỗi nhóm endpoint ≥1 request, assert **body**: 400/401/403/404/405/409/422 đúng mã, replay idempotency, xoay refresh token, 403 phân vai). PostgreSQL thật cục bộ (cluster port 5433) + CI service container. Suite chạy lặp trên DB bẩn không lỗi. Việc chạy thật đã **lộ ra và sửa 7 bug**: số bảng 46→47, `jsonb` viết lại replay body, `citext` không đọc được, 3 test rò dữ liệu, `ResponseCapture.StatusCode` không gán ⇒ idempotency abandon mọi write, enum trả số thay vì tên, `CountWelds` truy cột không tồn tại (2 bản sao) |
| W1-23 | **Kiểm mọi route qua OpenAPI** | `scripts/verify-api.py` | mọi operation trả lời được, không có 500, route bảo vệ không trả 200 cho người lạ | ✅ đọc `/openapi/v1.json` ⇒ **37 path / 59 operation**, gọi từng cái. Lần đầu chạy: **27 operation trả 500** — `BadHttpRequestException` (body thiếu/sai JSON) bị bắt như lỗi server. Đã sửa: nay **400 `malformed_request`**. Sau khi sửa: **0 lỗi 500** |
| W1-09 | Nối `AccessRules` (4 verb) vào call site | `src/WMS.Server/Auth/AccessGate.cs` | `Operator` **không** gọi được `DeleteProject`/`ClearData`/`RestoreBackup`/`ManageUsers` | ✅ **cho phạm vi Wave 1 (đóng 24/10/2026):** `AccessGate.Ensure(role, verb)` gọi trong endpoint; `ManageUsers` gắn vào `/api/v1/users` + `/api/v1/audit` — `Operator` bị 403 (test HTTP xác nhận). `DeleteProject`/`ClearData`/`RestoreBackup` chưa có endpoint ⇒ gắn **khi endpoint của Wave 2 ra đời**, theo dõi ở từng việc W2 |
| W1-10 | Import/Export Excel **template-fill chạy trên server** | `src/WMS.Server/Features/Excel/` | mẫu của khách nằm trên server; export trả file đã điền; **round-trip y hệt** app cũ | ✅ **phần Wave 1 (đóng 24/10/2026):** `ExcelReader` + `ExcelWriter` + `GET /api/v1/welders:export` + 6 test **round-trip**; ClosedXML — cùng thư viện app cũ. Điền **mẫu của khách** (`register:export`, `weld-map:export`, `…:import`) cần `project` + template trên server ⇒ **Wave 2** |
| W1-20 | **Service + endpoint cho 7 bảng workforce** | `src/WMS.Server/Features/Workforce/` | luật ở domain được gọi; endpoint theo api-contract §3.1 | ✅ **2.018 dòng / 13 file.** `EmploymentService` `AvailabilityService` `TrainingService` `TaskService` `AttachmentService` `NotificationService` `AuditService` + `WorkforceContracts.cs` + 5 file endpoint (26 endpoint). Luật domain được gọi: `EmploymentRules.ValidateInput`/`ValidateTimeline` · `AvailabilityRules.ValidateBlock`/`DateRangesOverlap`/`Resolve` · `TrainingRules.Validate`/`TryComputeStatus` · `TaskDueRules.Bucket` · `EvidenceRules.SanitizeFileBase`/`PhotoBaseFor` |
| W1-21 | **Audit chỉ Admin đọc được** | `src/WMS.Server/Endpoints/AuditEndpoints.cs` | trail là dữ liệu nhạy cảm nhất; "ai đăng nhập cũng đọc" không phải là rào | ✅ `AccessGate.Ensure(caller.Role, AccessVerb.ManageUsers)` trên **cả 2** endpoint. Agent đã viết **không có** kiểm tra vai trò — đây là lỗi thật, đã sửa |
| W1-22 | **"Thợ này có đi làm được hôm nay không?"** | `src/WMS.Server/Features/Workforce/ReadinessService.cs`, `GET /api/v1/welders/{id}/readiness` | `ReadinessRules.Assess` được gọi với đủ 6 đầu vào; **ngày hỏng không được biến thành quyết định an toàn** | ✅ `ReadinessRules` là luật tinh vi nhất trong domain và **chưa từng được dùng** — nay đã nối. Ghép 4 nguồn: trạng thái thợ · kỳ làm việc · block availability · **tình trạng chứng chỉ TẠI NGÀY ĐÓ** (không phải hôm nay). 13 test, trong đó **4 test về ngày hỏng**: một dòng hỏng **không** bị tính là "không phủ ngày" (sẽ đuổi thợ khỏi công trường vì lỗi gõ của người khác) mà được **báo là cảnh báo** |
| W1-12 | Web client: màn hồ sơ thợ + danh sách chứng chỉ | `src/WMS.Web/Pages/` | 2 màn chạy thật với API; dùng `WMS.Domain` để tính trạng thái chứng chỉ | ✅ **10 màn, render trong trình duyệt thật** — `Welders` · `WelderDetail` · `Suppliers` · `Certificates` · `Tasks` · `Notifications` · `Audit` · `Workforce` (employment + availability + training cho một thợ). Roster là **thẻ xếp dọc** (không phải bảng) để dùng được ở 360px. 409 hiện **tên người sửa** và **bỏ edit, không merge**. **`validUntil` chỉ là hint**, server quyết định. Link Audit **chỉ hiện với Admin** |
| W1-13 | **Đăng nhập bằng token** — `POST /api/v1/auth/login` `/refresh` `/logout` | `src/WMS.Server/Endpoints/AuthEndpoints.cs`, `src/WMS.Server/Data/Repositories/SessionRepository.cs` | token do `SessionRules` sinh; DB **chỉ** lưu hash (`SessionRules.HashToken`); refresh **xoay** token — dòng cũ `revoked_reason='Rotated'`; trình bày lại token đã xoay ⇒ `SessionRules.ShouldRevokeAllSessions` ⇒ thu hồi **toàn bộ** phiên của user đó | ✅ `login` `refresh` `logout` `me`; token **opaque** chứ không phải JWT — lý do ở api-contract §2.0; có test cho cả 4 nhánh |
| W1-14 | **Map identity** Windows/OIDC → `app_user` | `src/WMS.Server/Auth/IdentityMapper.cs` | map theo `windows_sid` / `upn` / `oidc_subject`; user chưa map ⇒ **403 `forbidden`** (không tự tạo user); `/api/v1/me` trả user + vai trò + danh sách dự án được phép (`SessionRules.CanAccessProject`) | 🔒 **chuyển sang Wave 4 (quyết định 24/10/2026)** — chờ CNTT (Keycloak/Entra) + IIS; desktop chạy bằng mật khẩu nội bộ nên không bị chặn. Theo dõi ở W4-07 |
| W1-15 | **Màn đăng nhập + trạng thái phiên** ở web client | `src/WMS.Web/Pages/Login.razor`, `src/WMS.Web/Services/AuthState.cs` | đăng nhập được; phiên sống qua lần mở lại app; đăng xuất thì **server cũng** thu hồi | ✅ `Login.razor` + `AuthState` + `ApiClient` (tự refresh khi 401, **đúng một lần**); token lưu trong `localStorage` — đánh đổi đã ghi trong comment |
| W1-16 | **Tạo tài khoản admin đầu tiên** bằng lệnh | `src/WMS.Server/Program.cs` (`--create-admin`) | chạy một lần trên máy chủ; chạy lại thì **không** đổi gì | ✅ `--create-admin --username --password`; từ chối nếu tài khoản đã tồn tại (không âm thầm reset mật khẩu) |
| W1-17 | **Luật nhóm 1** — `PeopleService` | `src/WMS.Server/Features/People/PeopleService.cs` | mọi luật của app cũ được port; 22 test với fake in-memory | ✅ 709 dòng. Port từ app cũ: chuẩn hoá tên (`WelderName`), `valid_until` **đúng 180 ngày** khi origin ∈ {New, Re}, `Pre-Qualified` miễn luật, `IssuerValidityYears` chỉ gợi ý cho `expiry_date`, chặn xoá thợ có mối hàn, chặn xoá chứng chỉ đã vào register, CCCD chỉ **cảnh báo**. 22 test trong `tests/WMS.Server.Tests/Features/PeopleServiceTests.cs` |
| W1-18 | **Trạng thái chứng chỉ** tính lúc đọc | `src/WMS.Server/Data/Repositories/CertificateRepository.cs` | trạng thái là **tính**, không phải cột; 4 nhãn; nhãn lạ ⇒ 0 dòng | ✅ biểu thức `CASE` **một hằng C#**, dùng lại ở cả `SELECT` lẫn `WHERE` ⇒ không thể lệch. `@today` và `@soon` đều bind; ngưỡng 30 **không** nằm trong SQL (`CertRules.ExpiringSoonDays`) |
| W1-19 | **Bảng `blob` + `blob_upload`** | `db/migrations/0003_blob.sql` | DB giữ `sha256` + `sizeBytes` + `contentType` + `fileName` như api-contract §4.3 đòi | ✅ **Khoảng trống schema thật do phát hiện khi viết repository:** 4 bảng (`attachment`, `weld_map_row`, `material_item`, `itp_signoff`) đã trỏ tới `*_blob_sha256` nhưng **không có bảng nào** để tra hash đó. Migration `0003_blob.sql` thêm `blob` (khoá `sha256` ⇒ **tự dedupe**) + `blob_upload` (upload nhiều phần, có `expires_at` để dọn). Tổng bảng: 42 → **46** |

> **Vì sao `PeopleService` có interface cho repository** (`IWelderRepository`…): vì máy này
> **không có PostgreSQL**, một luật chỉ kiểm được bằng DB thì chỉ chạy được ở CI. Có
> interface thì luật test được ở **mọi máy**, trong 1 giây. Fake của nhóm 1 nằm ở
> `tests/WMS.Server.Tests/Features/FakePeopleStores.cs` (5 lớp, vì `FindById` và
> `SoftDelete` xuất hiện ở nhiều interface với cùng tham số nhưng khác kiểu trả về).

> **Vì sao có `scripts/verify-web.py`:** Blazor render ở **client**, nên "GET trả 200"
> không chứng minh được gì — HTML server gửi là một vỏ có spinner, app chỉ tồn tại sau khi
> WebAssembly chạy. Script này mở từng màn trong **trình duyệt thật** (Playwright),
> chờ spinner biến mất, và báo lỗi console + **kiểm tra tràn ngang ở 360px**.
> Ba lỗi nghiêm trọng của Wave 1 (client gọi chính nó, CORS chặn, server không khởi
> động) **đều không lộ ra** nếu không có bước này.
>
> `scripts/verify-signin.py` đi tiếp: đăng nhập thật rồi kiểm tra roster có hiện dữ liệu.

> **Lưu ý luật nhà (quan trọng):** `AGENTS.md` của hệ thống cũ cấm *"gộp 12 CRUD service
> thành generic repository"*. **Luật đó không bị bỏ, mà đổi lý do:** ở hệ thống cũ, mỗi
> service mang **luật nghiệp vụ** riêng nên gộp lại là abstraction chết. Ở hệ thống mới,
> **luật nằm ở `WMS.Domain`** (dùng chung server + browser) ⇒ repository chỉ là **ánh xạ dòng**,
> không có luật nào để mất. Vẫn **một repository mỗi bảng**, không một `GenericRepository<T>`.

**Cổng Wave 1:** người thật đăng nhập, thêm/sửa thợ + chứng chỉ qua API · **hai người sửa
cùng một chứng chỉ** ⇒ một người thấy 409 với tên người sửa và thời điểm · import/export
Excel round-trip không lệch dòng nào so với app cũ.

> **Wave 1 ĐÓNG (24/10/2026).** Máy đã kiểm chứng: đăng nhập thật, thêm/sửa thợ + chứng chỉ
> qua HTTP, xung đột 409 mang tên người sửa và thời điểm (test HTTP `A_stale_version_…`),
> Excel roster round-trip (6 test). Hai điều kiện cần **người thật** cầm máy — thử 409 bằng
> hai trình duyệt và so register với app cũ — chuyển thành checklist đầu Wave 2.

---

## 4. WAVE 2 — 8 nhóm còn lại + 9 bảng mới

> ⚠️ **Phát hiện khi lập kế hoạch chi tiết:** `WMS.Domain` **không có luật nào** cho 9 bảng
> mới. Kiến trúc đặt trên "luật nằm ở `WMS.Domain`, server và client dùng chung" — nên
> **4 file luật mới là bắt buộc**, không phải tuỳ chọn. Không có chúng, 9 bảng mới sẽ là
> 9 bảng **không có luật** ⇒ client và server không thống nhất ⇒ mọi kiểm tra phải chạy ở
> server ⇒ app điện thoại mất độ trễ, và bản web phải gọi server cho mọi cảnh báo.

| Mã | Việc | File | Xong khi | Trạng thái |
|---|---|---|---|---|
| W2-01 | **Luật vật tư** — heat, MTC, chủng loại, số lượng | `src/WMS.Domain/Materials/MaterialRules.cs` | validate `material_item` + `material_allocation`; test trong `tests/WMS.Domain.Tests/Materials/` | ○ |
| W2-02 | **Luật HSE** — giấy phép, họp an toàn, sự cố | `src/WMS.Domain/Hse/HseRules.cs` | validate `permit` + `toolbox_talk` + `hse_event` | ○ |
| W2-03 | **Luật ITP** — điểm kiểm tra, điều kiện nghiệm thu | `src/WMS.Domain/Itp/ItpRules.cs` | validate `itp_document` + `itp_line` + `itp_signoff` | ○ |
| W2-04 | **Luật thanh toán** — cột mốc, tiến độ, giá trị hợp đồng | `src/WMS.Domain/Commercial/MilestoneRules.cs` | validate `milestone`; **luật này chỉ chạy ở server** (Tầng 3) | ○ |
| W2-05 | Nhóm 2 — **bảng sản xuất**: `item` `item_activity` `weld_event` | `src/WMS.Server/Endpoints/ItemsEndpoints.cs` | ghi weld kiểm chứng chứng chỉ **tại ngày hàn** (`CertStandingAtWeld`) | ○ |
| W2-06 | Nhóm 3 — NDT & chất lượng | `src/WMS.Server/Endpoints/QualityEndpoints.cs` | `ndt_result` là **append-only** ⇒ không bao giờ 409 | ○ |
| W2-07 | Nhóm 4 — bản vẽ & trace | `src/WMS.Server/Endpoints/TraceEndpoints.cs` | `AcceptanceRules` chạy ở server; clause AWS/ASME trả về nguyên văn | ○ |
| W2-08 | Nhóm 5 — vật tư & heat | `src/WMS.Server/Endpoints/MaterialEndpoints.cs` | cấp vật tư là **sổ append-only**; số còn lại tính ra, không lưu | ○ |
| W2-09 | Nhóm 6 — ITP & nghiệm thu | `src/WMS.Server/Endpoints/ItpEndpoints.cs` | `itp_signoff` **version-checked** (có `status` `Pending→Passed`) | ○ |
| W2-10 | Nhóm 7 — HSE | `src/WMS.Server/Endpoints/HseEndpoints.cs` | `hse_event` version-checked (cờ `closed`) | ○ |
| W2-11 | Nhóm 8 — thanh toán | `src/WMS.Server/Endpoints/MilestoneEndpoints.cs` | **chỉ GET**; mọi lệnh ghi ⇒ `405` | ○ |
| W2-12 | Nhóm 9 — hồ sơ & báo cáo | `src/WMS.Server/Endpoints/ReportsEndpoints.cs` | báo cáo cấp công ty (đã có logic ở `CompanyReportService` cũ) | ○ |
| W2-13 | Blob store content-addressed | `src/WMS.Server/Features/Blobs/` | upload 4 MB chunk + resume; tải theo `sha256`; tên file **content-addressed** | ○ |
| W2-14 | Cảnh báo do **server** gửi | `src/WMS.Server/Features/Alerts/` | `GET /alerts` + Web Push; **không** còn timer cục bộ như app cũ | ○ |
| W2-15 | Test tích hợp 8 nhóm | `tests/WMS.Server.Tests/Integration/` | mỗi bảng ≥1 test; append-only không bao giờ 409 | ○ |

**Cổng Wave 2:** 9 bảng mới có **luật riêng trong `WMS.Domain`** · một mối hàn ghi bằng
chứng chỉ hết hạn vẫn được nhận kèm cảnh báo (không bị chặn) · thanh toán **không** ghi
được từ client.

---

## 4b. WAVE 2D — App desktop Windows (Blazor Hybrid)

> Kế hoạch chi tiết + lý do chọn kiến trúc: [`desktop-plan.md`](./desktop-plan.md).
> Chạy **song song Wave 2**: W2D-01 chỉ phụ thuộc W1 (đã có); màn của các nhóm Wave 2 ra
> **thêm vào RCL** khi endpoint nhóm đó xong.

| Mã | Việc | File | Xong khi | Trạng thái |
|---|---|---|---|---|
| W2D-01 | Tách UI dùng chung — RCL `WMS.Web.UI` | `src/WMS.Web.UI/` (mới), `src/WMS.Web/` | 10 màn + layout + service sang RCL; WASM host còn `Program.cs` + `wwwroot`; `verify-web.py` + `verify-signin.py` **chạy lại xanh ngay sau khi tách, trước khi đụng desktop** | ● (commit 1e7ce69) |
| W2D-02 | Host desktop — WPF + `BlazorWebView` | `src/WMS.Desktop/` (mới) | exe chạy, đăng nhập thật (server + PG 5433), đủ 10 màn, không exception | ● |
| W2D-03 | `IPlatform` — thu phần chạm trình duyệt về một interface | `WMS.Web.UI/Services/IPlatform.cs`, `BrowserPlatform`, `WindowsPlatform` | WASM: phiên sống qua lần mở lại app như cũ · desktop: token DPAPI CurrentUser, đóng mở app còn phiên · grep `IJSRuntime` ngoài `BrowserPlatform` ⇒ 0 | ● |
| W2D-04 | Cấu hình server + trạng thái kết nối | `src/WMS.Desktop/appsettings.json`, màn Settings | đổi URL không phải sửa file tay; `/readyz` hiển thị trạng thái server; mất server ⇒ báo rõ "không tới được server", không crash | ● |
| W2D-05 | Excel qua hộp thoại Windows | RCL + `WindowsPlatform` | Xuất ⇒ `SaveFileDialog` ⇒ file `.xlsx` mở bằng Excel được; format do 6 test round-trip của W1-10 bảo đảm — wave này chỉ lớp dialog | ● |
| W2D-06 | Đóng gói + hướng dẫn cài | `scripts/build-desktop.ps1` | publish self-contained single-file win-x64; **chạy từ thư mục sạch trên máy này, không cần .NET SDK**; thiếu WebView2 ⇒ chỉ đường cài bootstrapper, không crash trắng | ● (zip `dist/wms-desktop-0.1.0.zip`, chạy từ thư mục sạch đã kiểm chứng) |
| W2D-07 | CI job build desktop (artifact) | `.github/workflows/ci.yml` | job publish + upload artifact | ● (job `desktop`, chạy trên push main) |

**Cổng Wave 2D:** người văn phòng cài từ zip trên máy Windows thường — đăng nhập thật,
thao tác đủ 10 màn, xuất Excel, dùng cả ngày **không mở trình duyệt**; đóng app mở lại
còn phiên; mất mạng server ⇒ thông báo rõ, không mất form đang mở. WASM **không hồi quy**
(cùng một RCL: verify-web + verify-signin xanh).

---

## 4c. WAVE 2M — Drawing List · Bill of Material · Weld Map (độc lập)

> Kế hoạch chi tiết: [`drawing-bom-weldmap-plan.md`](./drawing-bom-weldmap-plan.md).
> Yêu cầu người dùng 25/10/2026: dựng **ba mô-đun độc lập**, chưa liên kết gì giữa
> chúng (bảng nối + `QacLinkMatcher` bị cấm đụng — có grep kiểm chứng ở cổng).
> Bảng DB và luật import đã có sẵn từ Wave 0; lỗ hổng chặn duy nhất là chưa có
> endpoint tạo `project` — W2M-00 đóng lỗ hổng đó trước. Trùng lặp với W2-01
> (luật vật tư) và một phần W2-07/W2-08: **W2M ĐÓNG (25/10/2026)** — W2-01 coi
> là xong phần luật `MaterialRules`; W2-07 còn lại Weld Map export; W2-08 còn
> lại `material_issue` + import + allocations.

---

## 5. WAVE 3 — Web PWA / Android — **HOÃN** (mở lại khi desktop bàn giao)

> **Quyết định 24/10/2026:** ưu tiên desktop. Các việc dưới đây giữ nguyên mã và tiêu chí
> "xong khi" để khi mở lại là dùng được ngay; manifest + service worker đã có sẵn từ Wave 0.
> Client Android khi đó có thể là PWA hoặc app native gọi thẳng API contract — hợp đồng không đổi.

| Mã | Việc | File | Xong khi | Trạng thái |
|---|---|---|---|---|
| W3-01 | Bảng 14 cột + phân trang + lọc + `Ctrl+F` | `src/WMS.Web/Pages/Register.razor` | đọc được 200 dòng/trang mà không tải cả bảng về | ○ |
| W3-02 | **Hàng chờ ghi trong IndexedDB** | `src/WMS.Web/Services/WriteQueue.cs` | ghi NDT ở nơi sóng yếu ⇒ ra khỏi vùng ⇒ tự gửi; **không mất gì**; `clientOperationId` chống gửi trùng | ○ |
| W3-03 | **Cache blob đã mở** (Cache Storage) | `src/WMS.Web/Services/BlobCache.cs` | đọc lại được scan đã xem khi mất mạng; có quy tắc xoá cache | ○ |
| W3-04 | Camera (`capture="environment"`) | `src/WMS.Web/Services/Camera.cs` | chụp ảnh NDT ⇒ hash ⇒ upload chunk | ○ |
| W3-05 | Responsive: 1 layout cho máy tính lẫn điện thoại | `src/WMS.Web/wwwroot/css/app.css` | 360 px (điện thoại) và 1440 px (máy tính) đều dùng được | ○ |
| W3-06 | In (register, card, báo cáo) | `src/WMS.Web/Features/Printing.cs` | bản in khớp bản app cũ | ○ |
| W3-07 | Dashboard cấp công ty | `src/WMS.Web/Pages/Dashboard.razor` | cảnh báo hết hạn, tiến độ theo `item`, so sánh dự án | ○ |
| W3-08 | Màn duyệt (WPS, nghiệm thu) | `src/WMS.Web/Pages/Approvals.razor` | duyệt 1 WPS ⇒ mọi máy thấy ngay | ○ |
| W3-09 | Cài được + chạy offline | `src/WMS.Web/wwwroot/manifest.webmanifest` | cài từ trình duyệt; mở lại không có mạng vẫn vào được app | ○ |

**Cổng Wave 3:** **5 ca hiện trường thật** dùng web trên điện thoại — chụp ảnh, ghi hàng
chờ, rời vùng sóng yếu, quay lại có mạng ⇒ ảnh và dữ liệu tự lên server, **không mất gì** ·
không ca nào phải cài gì.

---

## 6. WAVE 4 — Cutover

| Mã | Việc | File | Xong khi | Trạng thái |
|---|---|---|---|---|
| W4-01 | ETL: đọc SQLite cũ → ghi PostgreSQL | `tools/WMS.Migrator/` | chạy trên **bản sao** trước; đếm dòng từng bảng khớp | ○ |
| W4-02 | **Data-check citext** bắt buộc | `tools/WMS.Migrator/PreChecks.cs` | quét cặp `ABC`/`abc` trùng nhau ở `certificate.issuer_cert_no` + `weld_map_row`; nếu có ⇒ báo, **không** siết index rồi fail | ○ |
| W4-03 | Backfill lô bootstrap cho `weld_map_row` | `tools/WMS.Migrator/` | mọi dòng Weld Map cũ có `batch_id` ⇒ `NOT NULL` không fail | ○ |
| W4-04 | Đối chiếu số dòng + checksum từng bảng | `tools/WMS.Migrator/` | bảng đối chiếu lưu lại; lệch ⇒ dừng | ○ |
| W4-05 | Chạy song song 2 tuần | — | người dùng thật ghi vào cả hai; app cũ có watermark "READ-ONLY, đang chuyển đổi" | ○ |
| W4-06 | Cutover + giữ app cũ 1 tháng | — | app cũ vẫn mở được và đọc được dữ liệu đã chuyển | ○ |
| W4-07 | **OIDC + Windows Auth** và `IdentityMapper` (dời từ W1-14, 24/10/2026) | `src/WMS.Server/Auth/IdentityMapper.cs` | đăng nhập bằng Keycloak/Entra hoặc Negotiate; user chưa map ⇒ 403 | ○ chờ CNTT |

**Cổng Wave 4:** số dòng khớp từng bảng · 2 tuần song song không có sự cố dữ liệu ·
app cũ còn mở được trong 1 tháng sau cutover.

---

## 7. Chiến lược test

| Tầng | Ở đâu | Chạy khi nào | Cần gì |
|---|---|---|---|
| **Luật** | `tests/WMS.Domain.Tests` (395 case, copy nguyên vẹn) | mỗi commit | không cần gì |
| **Luật mới** | `tests/WMS.Domain.Tests/{Materials,Hse,Itp,Commercial}` | mỗi commit | không cần gì |
| **Hợp đồng migration** | `tests/WMS.Server.Tests/MigrationFileTests` | mỗi commit | không cần gì |
| **Tích hợp server** | `tests/WMS.Server.Tests/Integration` | mỗi commit | **PostgreSQL thật** (CI có service container) |
| **Giao diện web** | `tests/WMS.Web.Tests` (bắt đầu ở W3-01) | mỗi commit | không cần gì |
| **Chấp nhận** | `scripts/acceptance.ps1` | trước mỗi cổng wave | PostgreSQL + trình duyệt |

> **Bài học từ hệ thống cũ:** `AGENTS.md` ghi *"**Hỏng âm thầm tệ hơn crash**… test phải
> assert **không faulted**, không chỉ assert text"* và *"Test mới phải **revert-verify**"*.
> Hai luật đó chuyển sang hệ thống mới nguyên vẹn.

---

## 8. Ba việc có thể làm song song, và vì sao

| Việc | Ai | Vì sao độc lập |
|---|---|---|
| **Luật mới cho 9 bảng mới** (W2-01…W2-04) | 1 người | Chỉ đụng `WMS.Domain` — không đụng server, không đụng schema |
| **Endpoint nhóm 1** (W1-07…W1-09) | 1 người | Chỉ đụng `WMS.Server` |
| **Web client** (W3-01…) | 1 người | Chỉ đụng `WMS.Web` |
| **App desktop** (W2D-01…) | 1 người | Chỉ đụng `WMS.Web*` + `WMS.Desktop` (mới) — không đụng server, domain, schema |
| **ETL cutover** (W4-01…) | 1 người | Chỉ đụng `tools/` |

Bốn đường đầu **không giao nhau ở file** ⇒ chạy song song được. Đường thứ năm chỉ mở sau
khi schema ổn định.

---

## 9. Những gì chưa chắc — cần người khác xác nhận

> **Đây là danh sách DUY NHẤT của các câu hỏi mở.** Nó gộp ba danh sách trước đó
> (`db/README.md` §9, `plan-rebuild-wms-platform-2026-10-22.md` §6, và bản nháp của chính tài
> liệu này) — ba danh sách rời rạc là ba danh sách sẽ lệch nhau. Hai tài liệu kia giờ
> **trỏ về đây** thay vì giữ danh sách riêng.

| # | Câu hỏi | Chặn việc nào | Ảnh hưởng |
|---|---|---|---|
| ✅ 1 | **ĐÃ QUYẾT (24/10/2026): desktop trước, Android để sau** — client hiện trường không còn là câu hỏi chặn của phần desktop | **W3 toàn bộ** | Wave 3 hoãn; khi mở lại, chọn PWA hay app native gọi cùng API contract |
| 🔴 2 | `app_user.role` giữ `CHECK (Admin, Operator)` hay mở rộng cho RBAC của OIDC? | **W1-05, W1-09** | `app_user` + middleware phân quyền |
| 🔴 3 | Tập `status` của `itp_document` / `itp_line` / `milestone` | **W2-09, W2-10, W2-11** | CHECK constraint + API. *(Lựa chọn hiện tại là của tác giả schema, KHÔNG phải từ đặc tả)* |
| 4 | `updated_at` do trigger DB hay app tự set? | W1-01, W1-03 | Mọi lệnh ghi |
| 5 | File đính kèm lên server hay vẫn ở Drive của khách? | W2-13, W3-03 | Dung lượng file share + cache tài liệu |
| 6 | Trục `item` theo mối hàn đơn lẻ hay theo spool/assembly? | W2-05 | Khối lượng dữ liệu + cây bảng |
| 7 | Mã `item` lấy từ bản vẽ hay tự sinh? | W2-05 | Có cần import danh sách món từ BOM/mảng hàn |
| 8 | Tiến độ tính theo số mối hàn hay giá trị hợp đồng? | W2-11 | `milestone` có cần trọng số không |
| 9 | Thanh toán chỉ ghi nhận hay phải xuất hồ sơ quyết toán (BOQ)? | W2-11, W2-13 | Có thêm luồng file cho nhóm server-only |
| 10 | HSE theo pháp luật VN (NĐ 84) hay chỉ checklist nội bộ? | W2-02, W2-10 | `hse_event` có cần trường bắt buộc theo luật |
| 11 | Vật tư có cần số lượng tồn kho không? | W2-01, W2-08 | `material_item` có cột số lượng (LWW) hay chỉ sổ cấp (append-only) |
| 12 | `material_item.heat_no` unique theo dự án hay toàn hệ thống? | W2-01, W2-08 | Số heat của cùng nhà máy có thể trùng giữa 2 dự án |
| 13 | `welder.id_number` unique có phân biệt hoa/thường không? | W1-07 | Giữ nguyên hệ cũ (phân biệt) hay không |
| 14 | `push_subscription`: `endpoint` unique toàn hệ thống hay `(device_id, endpoint)`? | W2-14 | Schema hiện dùng composite + index thường trên `endpoint` |
| 15 | `idempotency_record` khoá `(org_id, key)` hay `key` thuần? | W1-06 | Schema hiện dùng `(org_id, key)` |
| 16 | Xoá `org` thì xử lý thế nào? | W2-15 | Chặn · cascade · hay chỉ vô hiệu hoá |
| 17 | Xoá thợ khi còn `item_activity.actor_welder_id` trỏ tới? | W2-05 | FK hiện **không** có `ON DELETE` ⇒ xoá sẽ bị chặn |
| 18 | Bao nhiêu người dùng đồng thời? | — | Có cần tách `Standard` edition / HA không |
| 19 | Desktop có **bắt buộc** chạy khi mất mạng tới server không (hàng chờ ghi offline)? | W2D-04, (W3-02) | Mặc định: **cần mạng**; nếu cần offline thì `WriteQueue` đặt trong RCL dùng chung cả hai host — chi tiết `desktop-plan.md` §7 |

> **Còn hai câu 🔴 chặn code:** RBAC khi chuyển OIDC (câu 2 — chặn W1-09/W1-05 phần còn lại)
> và tập `status` của `itp_document`/`itp_line`/`milestone` (câu 3 — chặn W2-09…W2-11).
> **Câu 1 đã quyết (24/10/2026): desktop trước, Android để sau** — Wave 3 hoãn, không còn
> là câu hỏi chặn của phần desktop.

---

## 10. Mốc bàn giao từng wave

| Wave | Bàn giao được | Dùng thử bằng cách nào |
|---|---|---|
| 0 | Repo, schema, hợp đồng API, CI | `dotnet build` + `dotnet test` + job schema trên PG thật |
| 1 | API nhóm hồ sơ thợ + 2 màn web | đăng nhập, thêm/sửa thợ, **thử xung đột 409** bằng 2 trình duyệt |
| 2 | 9 nhóm + 9 bảng mới + 4 file luật | ghi 1 mối hàn thật, xem NDT, nghiệm thu, HSE |
| 2D | App desktop Windows (exe) | cài từ zip, đăng nhập, dùng thử cả ngày **không mở trình duyệt** |
| 3 | PWA đầy đủ (**hoãn** — mở lại khi desktop bàn giao) | **5 ca hiện trường thật** trên điện thoại — khi wave mở lại |
| 4 | Hệ thống thay thế app cũ | 2 tuần song song, đối chiếu số dòng |
