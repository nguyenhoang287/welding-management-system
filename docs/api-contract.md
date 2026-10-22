# Hợp đồng API (REST) — WMS Wave 0

**Ngày:** 22/10/2026 · **Trạng thái:** DRAFT — đang chờ review
**Nguồn:** `plan-rebuild-wms-platform-2026-10-22.md` §3.1–§3.5 · `architecture.md` §2, §11 ·
`plan-platform-v2-2026-09-29.md` §2.4 · `WMS.Domain` · `WMS.Application/Contracts`
**Phạm vi:** API của hệ thống WMS **mới** (multi-user, server-first, PostgreSQL, một web app PWA).

> Tài liệu này là **hợp đồng giữa server và client**, không phải tài liệu kiểm thử. Mọi endpoint
> dưới đây đều truy vết được về một bảng trong 40 bảng (§1 của plan) hoặc về một cơ chế đã nêu
> ở §3.2/§3.4 của plan — cột **Nguồn** trong bảng tổng hợp (§6) cho biết endpoint đó phục vụ
> bảng nào. Endpoint nào không có bảng gốc thì đã được đánh dấu bằng cơ chế, không phải bằng bảng.

---

## 0. Nguyên tắc bất di bất dịch

| # | Nguyên tắc | Hệ quả cho client |
|---|---|---|
| P1 | **Server là nguồn sự thật duy nhất.** Không có replication, không tombstone, không `uid` toàn cục | Client không bao giờ tự quyết dữ liệu nào là "đúng" |
| P2 | **Một cơ chế xung đột duy nhất: cột `version`** (optimistic concurrency) | Client luôn gửi `version` của dòng nó đang nhìn thấy |
| P3 | **Không có chính sách merge.** Không bao giờ tự động trộn hai bản | 409 ⇒ client hiển thị "đã có người sửa" và để user chọn |
| P4 | **Luật nghiệp vụ nằm ở `WMS.Domain`**, server và client gọi **cùng một bộ luật** | Client có thể hiển thị cảnh báo trước khi gửi, nhưng **server mới là nơi quyết định** |
| P5 | **Sự kiện chỉ thêm dòng; dữ liệu chính dùng `version`** | Xem bảng phân loại ở §1.2 |
| P6 | **`milestone` là server-only** — không có endpoint ghi cho client | Xem §3.8 |
| P7 | **File phải lên server.** DB giữ `sha256` + kích thước, không giữ "đường dẫn trên đĩa người dùng" | Xem §4.3 |

---

## 1. Nguyên tắc chung

### 1.1 Base path, định dạng, quy ước

- Base path: **`/api/v1`**. Mọi endpoint trong tài liệu này bắt đầu bằng `/api/v1`.
- Mã hoá: **UTF-8**. Request/response `Content-Type: application/json` (`charset=utf-8` là tuỳ chọn).
- JSON: **camelCase** cho tên field (`qtyPlanned`, `weldedDate`, `clientOperationId`).
  Giá trị **enum giữ nguyên chữ hoa chữ thường như trong `WMS.Domain`** (`Joint`, `InProgress`,
  `Accept`, `Pre-Qualified`, `HotWork`, `Passed`, `N/A`) — vì server và client dùng chung hằng số.
- Ngày: **ISO-8601**. Ngày không có giờ → `yyyy-MM-dd` (đúng `CertRules.IsoFormat`).
  Thời điểm → `yyyy-MM-ddTHH:mm:ssZ` (UTC).
- Số: JSON number. Tiền tệ: `amount` là số + `currency` (ISO-4217, mặc định `VND`).
- Mã/identifier trong path: `long` (`id`) hoặc slug (`{code}` dự án, `{sha256}` blob).
  Tra cứu mã dự án **không phân biệt hoa thường** (tương đương `COLLATE NOCASE` cũ).

**Shape của response** (phải nhất quán để client viết một hàm generic):

| Loại | Body |
|---|---|
| List | `{ items: [...], total: 1234, page: 1, pageSize: 200 }` — **bọc trực tiếp, không có `data`** |
| Đọc 1 dòng | **đối tượng thẳng**, không bọc: `{ "id": 412, "code": "…", "version": 3, … }` |
| Ghi (thành công) | **envelope theo `MutationResult<T>`** (xem §1.8) |
| Ghi (thất bại) | **envelope lỗi** (xem §1.6) |

### 1.2 Hai mô hình ghi — phân loại theo từng bảng

Đây là quyết định quan trọng nhất của hợp đồng, vì nó quyết định endpoint nào có `version`, endpoint
nào không, và 409 xảy ra ở đâu. Cơ sở: plan §3.2 — *"Sự kiện: chỉ thêm dòng, không sửa dòng cũ"* /
*"Dữ liệu chính: optimistic concurrency theo `version`"*.

| Mô hình | Quy tắc | Bảng thuộc mô hình | Endpoint ghi |
|---|---|---|---|
| **A — Append-only** | Chỉ `POST`. Sửa một sự kiện đã xảy ra = **thêm dòng mới**; dòng mới nhất cho cùng khóa tự nhiên là trạng thái hiện tại. **Không có `version`, không bao giờ 409.** | `weld_event`, `ndt_result`, `quality_event`, `item_activity`, `export_log`, `qac_import_batch`, `qac_source_row`, `weld_map_row` | `POST` (và `POST …:import` cho bản hàng loạt) |
| **B — Version-checked** | Mọi verb ghi được mở cho bảng đó (`POST` / `PATCH` / `DELETE`) đều mang `version` của dòng client đang nhìn thấy. Lệch ⇒ `409`. Xoá là **xoá mềm** (`deleted_at`, `deleted_by`) trên bảng cần truy vết. | `welder`, `certificate`, `assignment`, `register_entry`, `supplier`, `welder_employment`, `availability_block`, `training_record`, `attachment`, `item`, `drawing`, `item_drawing`, `material_item`, `material_allocation`, `permit`, `toolbox_talk`, `hse_event`, `itp_document`, `itp_line`, `itp_signoff`, `task`, `project` | đầy đủ CRUD |

> **Hai ngoại lệ đã cân nhắc, ghi lại ở §7.2 để người khác xác nhận:**
> `hse_event` (có cờ `closed` + `action` điền sau) và `itp_signoff` (bảng có
> `UNIQUE(itp_line_id, item_id)` + `status` thay đổi được `Pending→Passed`) **không thể vừa
> append-only vừa giữ ràng buộc hiện có**. Tài liệu này xếp chúng vào **mô hình B**.

### 1.3 Optimistic concurrency và hình dạng `409 Conflict`

Mọi dòng thuộc mô hình B có cột `version INTEGER NOT NULL DEFAULT 1` (plan §3.1) và **luôn
trả về `version` trong cả response list lẫn response chi tiết** — để client có thể `PATCH`
thẳng từ dòng đang hiển thị mà không cần gọi `GET` lại.

Client gửi `version` trong **body** (không phải query string) của `PATCH`/`DELETE`:

```http
PATCH /api/v1/items/412
{ "version": 7, "status": "Complete", "description": "Đã hoàn thành gia công" }
```

Server chạy `UPDATE … SET version = version + 1, updated_at = now(), updated_by = :user
WHERE id = :id AND version = :expectedVersion`. **0 dòng bị ảnh hưởng ⇒ `409`**, body phải
chứa **trạng thái hiện tại của server** + **ai sửa lúc nào**:

```json
{
  "error": {
    "code": "conflict",
    "message": "Mã hàn 412 đã bị Nguyễn Văn A sửa lúc 22/10/2026 16:40.",
    "conflict": {
      "resource": "item", "id": 412,
      "expectedVersion": 7, "currentVersion": 9,
      "changedBy": { "userId": "u-102", "displayName": "Nguyễn Văn A" },
      "changedAt": "2026-10-22T09:40:12Z",
      "changedFields": ["status", "description"],
      "current": {
        "id": 412, "code": "S-14-203-A", "kind": "Joint", "status": "Complete", "qtyPlanned": 1,
        "version": 9, "updatedAt": "2026-10-22T09:40:12Z",
        "updatedBy": { "userId": "u-102", "displayName": "Nguyễn Văn A" }
      }
    }
  }
}
```

Quy tắc bắt buộc:

- **`409` chỉ dành cho xung đột `version`.** Không dùng 409 cho trùng khóa hay vi phạm luật —
  xem §1.6. Client gặp 409 thì biết chắc phải `GET` lại rồi hỏi user, không cần phân biệt.
- `current` là **bản ghi đầy đủ hiện tại của server** (không phải patch), đủ để client vẽ lại
  form mà không cần gọi thêm.
- `changedFields` là *hint*, có thể bỏ trống nếu server không theo dõi diff chi tiết.
- `DELETE` cũng dùng cơ chế này: `DELETE /api/v1/items/412` với body `{"version": 7}`.
  Xoá dòng đã bị xoá ⇒ `404 not_found` (không phải 409).

### 1.4 Phân trang

Mọi endpoint trả về **một danh sách** đều dùng query string:

| Tham số | Kiểu | Mặc định | Quy tắc |
|---|---|---|---|
| `page` | int ≥ 1 | `1` | Trang 1-based |
| `pageSize` | int | `200` | Tối đa `1000`. `pageSize=0` ⇒ không giới hạn (**chỉ dành cho export, không dành cho UI**) |

Response **luôn** có đủ 4 trường, kể cả khi rỗng:

```json
{ "items": [], "total": 0, "page": 1, "pageSize": 200 }
```

`total` là tổng số dòng **trước khi phân trang** (đã áp filter) — client dùng nó để tính
số trang. Server phải `COUNT` cùng điều kiện `WHERE` với câu truy vấn chính.

### 1.5 Lọc, tìm kiếm, sắp xếp

Quy ước chung cho mọi endpoint list:

| Tham số | Ý nghĩa |
|---|---|
| `q=` | Tìm kiếm text trên các cột "tên" của bảng (ví dụ `item`: `code`, `description`, `systemRef`, `drawingNo`) |
| `status=` | Lọc theo trạng thái. Nhiều giá trị: `status=Planned,Hold` (phân tách bằng dấu phẩy, **OR**) |
| `kind=` | Lọc theo phân loại (`item.kind`, `permit.kind`, `hse_event.kind`, `activity.kind`) |
| `from=` / `to=` | Khoảng ngày, `yyyy-MM-dd`, **bao gồm hai đầu** |
| `sort=` | `field` hoặc `field:asc` / `field:desc`. Mặc định: khóa chính tăng dần (ví dụ `item.code` tăng dần, không phân biệt hoa thường) |
| `includeDeleted=` | Chỉ `true` với vai trò `Admin`, mặc định `false` (bản ghi xoá mềm không hiện) |

Giá trị lọc sai kiểu (ví dụ `status=Blah`) ⇒ `400 validation_failed` kèm `fieldErrors`.
Lọc theo trường **không tồn tại trong bảng** ⇒ `400 validation_failed` (bắt client gõ đúng).

### 1.6 Lỗi

**Mọi lỗi** (kể cả 500) trả về đúng một hình:

```json
{
  "error": {
    "code": "validation_failed",
    "message": "Dữ liệu không hợp lệ.",
    "fieldErrors": { "code": "Mã hàn là bắt buộc.", "qtyPlanned": "Số lượng phải lớn hơn 0." }
  }
}
```

`fieldErrors` là **tuỳ chọn** — chỉ có khi lỗi gắn được với một field cụ thể. Với lỗi nhiều dòng
(import), dùng thêm `rowErrors` (xem §4.1).

**Danh mục `code` và HTTP status:**

| `code` | HTTP | Khi nào | Ghi chú |
|---|---|---|---|
| `validation_failed` | 400 | Body sai kiểu / thiếu / sai định dạng | Có `fieldErrors` |
| `unauthorized` | 401 | Thiếu token, token hết hạn, token sai | `WWW-Authenticate` |
| `forbidden` | 403 | Đã đăng nhập nhưng không có quyền / ngoài phạm vi dự án | Không tiết lộ sự tồn tại của dữ liệu ngoài phạm vi |
| `not_found` | 404 | Không có dòng, **hoặc** có nhưng user không có quyền đọc | Không phân biệt 2 trường hợp (chống dò) |
| `method_not_allowed` | 405 | Đúng path, sai method — **ví dụ `POST /milestones`** | Có `Allow` header |
| `conflict` | **409** | **Chỉ** lệch `version` | Có `error.conflict` (§1.3) |
| `idempotency_key_reuse` | 409 | Cùng `Idempotency-Key`, khác payload | Xem §1.7 |
| `payload_too_large` | 413 | Vượt giới hạn (import > 50 000 dòng, blob > giới hạn) | |
| `unsupported_media_type` | 415 | `Content-Type` không đúng (vd. gửi JSON lên endpoint blob) | |
| `unique_violation` | 422 | Trùng khóa / partial unique index (vd. 2 chứng chỉ cùng `issuerCertNo`) | **Không phải 409** — xem §7.1 D1 |
| `rejected_by_rule` | 422 | Luật nghiệp vụ từ chối (vd. `item.kind` không nhận weld) | `message` nói rõ luật nào |
| `import_failed` | 422 | Import hàng loạt có dòng lỗi | Có `error.rowErrors` |
| `rate_limited` | 429 | Vượt quota | `Retry-After` |
| `internal_error` | 500 | Lỗi ngoài dự kiến | **Không** trả chi tiết nội bộ; mọi lỗi được ghi log server kèm `operationId` |

> Server **không** trả stack trace, tên bảng, câu SQL hay đường dẫn file cho client.

### 1.7 Idempotency

Mọi `POST` nhận header **`Idempotency-Key`** (UUID v4, do client sinh). Bắt buộc cho:
nhập hàng loạt, ghi trong hàng chờ offline của PWA (§5.1), và mọi thao tác có thể gửi lại.

Cơ chế server:

1. Key lưu vào bảng `idempotency_record` (key, user_id, method, path, request_hash,
   response_status, response_body, created_at) — **bảng mới, cần thêm vào schema** (§7.3).
2. Cùng key + **cùng** `request_hash` + cùng user ⇒ trả lại **nguyên response cũ** với header
   `Idempotent-Replay: true`. Không ghi lần hai.
3. Cùng key + **khác** `request_hash` ⇒ `409 idempotency_key_reuse`.
4. Key sống 24 giờ rồi bị dọn. `GET`/`PATCH`/`DELETE` **không** dùng idempotency key.

`Idempotency-Key` phải là **UUID**, không phải timestamp — vì hai thiết bị có thể gửi cùng lúc.

### 1.8 Envelope của response ghi — bám sát `MutationResult<T>`

Server tái dùng đúng shape của `WMS.Application.Contracts.MutationResult<T>` để client và server
nói cùng một ngôn ngữ (tên field giữ nguyên: `Outcome` → `outcome`, `FieldErrors` →
`fieldErrors`, `UserMessage` → `userMessage`, `Warnings` → `warnings`, `RecoveryAction` →
`recoveryAction`):

```json
{
  "data": { "id": 412, "code": "S-14-203-A", "version": 1, "status": "Planned" },
  "outcome": "Committed",
  "operationId": "op_01HQ2Y3…",
  "fieldErrors": {},
  "warnings": [],
  "recoveryAction": null,
  "userMessage": "Đã tạo mã hàn S-14-203-A."
}
```

| `outcome` | HTTP | Nghĩa |
|---|---|---|
| `Committed` | 200/201 | Ghi thành công, không cảnh báo |
| `Committed` + `warnings` | 200/201 | Ghi thành công **có cảnh báo** — vd. chứng chỉ không hợp lệ tại ngày hàn |
| `Rejected` | theo §1.6 | Bị từ chối; body là **envelope lỗi** của §1.6, `fieldErrors` có nội dung |
| `SavedNeedsRegistration` | 200 | Master đã ghi nhưng phần dự án chưa ghi — chỉ dành cho thao tác 2 tầng (chưa dùng ở Wave 1–2 vì 1 database) |
| `NeedsRecovery` | 202 | Thao tác đang dở; `recoveryAction` nói cách tiếp tục |

> **Sửa (22/10/2026):** bản đầu của bảng này ghi `Rejected` → **422**. Điều đó
> mâu thuẫn với §1.6, vốn gán `validation_failed` → **400** và dành **422** cho
> `unique_violation` và `rejected_by_rule`. **§1.6 là danh mục quyết định** — nó phân biệt
> ba loại từ chối khác nhau, và client cần phân biệt được: một lỗi nhập liệu (sửa ô
> được) không giống một trùng khoá (sửa ô khác được) không giống một luật nghiệp vụ
> (không sửa được, phải gọi người khác). Vì vậy **HTTP status của một lệnh ghi bị từ
> chối lấy từ §1.6**, theo mã lỗi; `outcome` trong body vẫn là `Rejected`.

> Cảnh báo là **cảnh báo, không phải lỗi**. Ví dụ kinh điển của hệ thống này: mối hàn đã thực
> hiện bằng một chứng chỉ **không còn hiệu lực tại ngày hàn** — sự kiện đã xảy ra, không thể
> "sửa" nó, nên server **ghi vào báo cáo `warnings`** chứ không từ chối (xem `ItemRules.WeldWarnings`).

### 1.9 Audit

Mọi dòng đọc được đều có: `createdAt`, `updatedAt`, `createdBy`, `updatedBy` (FK `app_user`),
và `version`. Bảng cần truy vết còn có `deletedAt`, `deletedBy`. Chi tiết biến đổi nằm ở
bảng `audit_log` (append-only), **không** mở endpoint ghi cho client.

---

## 2. Xác thực & phân quyền

### 2.0 Ba phương thức, một bộ endpoint

Hệ thống có **một** bộ endpoint đăng nhập, và **phương thức** quyết định token trả về:

| Phương thức | Ai dùng | Token | Trạng thái |
|---|---|---|---|
| **`Password`** (tài khoản nội bộ) | Máy không thuộc domain, khi chưa có OIDC | **Opaque** — chuỗi ngẫu nhiên 32 byte, lưu **dạng hash SHA-256** trong `auth_session` | **Đã làm** |
| **`Oidc`** | Sau khi CNTT cấp Keycloak/Entra | **JWT** do IdP cấp | Chờ CNTT |
| **`Windows`** | Máy thuộc domain (Negotiate/Kerberos) | Không có token riêng; identity do Windows xác nhận | Chờ IIS/Windows Auth |

> **Vì sao tài khoản nội bộ dùng token OPAQUE chứ không phải JWT.**
> JWT không thu hồi được tức thì: để vô hiệu một token đã phát ra thì phải có denylist —
> mà denylist chính là một bảng session, chỉ khác hình thức. Với token opaque, việc
> thu hồi là **xoá một dòng**, và việc "token này còn sống không" là một câu hỏi
> trả lời được, không phải một phán đoán.
>
> Ngoài ra, token opaque cho phép **xoay vòng refresh token** và **phát hiện dùng lại**
> (xem `SessionRules.ShouldRevokeAllSessions`) — điều mà JWT không làm được mà không
> cần denylist. Đổi lại: client phải gọi `/auth/refresh` thay vì tự kiểm chữ ký, và
> client không tự đọc được vai trò trong token — nó hỏi `/api/v1/me`. Cả hai đều là
> đánh đổi đã biết và đều được nói ra ở đây.
>
> **Điều này là khác biệt thật với bản hợp đồng đầu tiên**, ghi vào đây để không ai
> phải tự tìm ra: bản đầu mô tả JWT cho mọi phương thức.

### 2.1 OIDC (mặc định, chờ CNTT)

- Issuer: Keycloak (nếu CNTT có) hoặc ASP.NET Core Identity + OpenIddict (plan §3.5).
- Access token: **JWT**, `aud = wms-api`, thời hạn đề xuất 15–30 phút (PWA cần refresh token).
- Header: `Authorization: Bearer <access_token>`.
- Claim bắt buộc trong token: `sub` (userId), `name`, `preferred_username`, `email`,
  `role` (`Admin` | `Operator`), `org_id`, `project_codes` (danh sách dự án được phép).
- `POST /api/v1/auth/login` — đổi authorization code (hoặc assertion do Windows cấp) lấy token.
- `POST /api/v1/auth/refresh` — đổi refresh token lấy access token mới.
- `POST /api/v1/auth/logout` — thu hồi refresh token (ghi vào `notification_history`? không —
  vào bảng session của IdP).

### 2.2 Windows Authentication (máy domain-joined)

Máy tính trong domain dùng **Windows Authentication (Negotiate/Kerberos)** — giữ nguyên nguyên
tắc *"không lưu mật khẩu trong ứng dụng"*. **Cùng một bộ endpoint**, không có API riêng.

| Đường vào | Cơ chế | Token mang theo | Dùng khi nào |
|---|---|---|---|
| Trình duyệt trên máy domain-joined | IdP (Keycloak/Entra) nhận Kerberos → trả JWT; hoặc reverse proxy (IIS) xử lý Negotiate rồi chuyển identity vào header | `Bearer <JWT>` | **Khuyến nghị** — PWA không thể tự làm Negotiate từ JS |
| Thick client trong domain | `Authorization: Negotiate <base64 Kerberos ticket>` | — | Client desktop trong LAN |
| Web server trực tiếp | IIS + `Windows Authentication` module, ASP.NET Core `UseWindowsAuthentication()` | — | Khi chưa có IdP |

Server map Windows identity → user `app_user` bằng claim `UPN`/`SID`; **người dùng chưa được map
thì bị từ chối 403**, không tự tạo user — tránh mọi tài khoản domain thành người dùng WMS.

> `GET /api/v1/me` trả `authentication.method` = `Password` | `Windows` | `Oidc` để client biết
> đang ở luồng nào (hữu ích cho UI: ẩn nút "đổi mật khẩu" khi đang dùng Windows).

### 2.4 Tài khoản nội bộ (đã làm)

Đường vào bằng **tài khoản nội bộ** — không cần CNTT, không cần IdP. Đây là phương thức
đầu tiên có thể chạy thật, và là phương thức mà `app_user.password_hash` được sinh ra để phục vụ.

| Endpoint | Việc | Ghi chú |
|---|---|---|
| `POST /api/v1/auth/login` | `{ username, password, deviceLabel? }` ⇒ token | Sai mật khẩu 5 lần ⇒ khoá 60 giây (`LoginPolicy`) |
| `POST /api/v1/auth/refresh` | `{ refreshToken }` ⇒ token mới | **Xoay vòng**: token cũ hết hiệu lực ngay |
| `POST /api/v1/auth/logout` | kết thúc phiên của token | Không cần body |
| `GET /api/v1/me` | ai tôi là, được làm gì | Trả cả 4 verb đã đóng, để client render |
| `GET /api/v1/users` | danh sách tài khoản | **Admin** |
| `POST /api/v1/users` | tạo tài khoản | **Admin** |
| `PATCH /api/v1/users/{id}` | sửa (tên, vai trò, khoá, dự án) | **Admin**; khoá ⇒ mọi phiên của tài khoản đó bị thu hồi |
| `POST /api/v1/users/{id}/password` | đổi mật khẩu | Của chính mình thì không cần Admin; đổi xong mọi phiên bị thu hồi |
| `GET /api/v1/users/{id}/sessions` | các phiên đang mở | Của chính mình thì không cần Admin |

**Mật khẩu**: lưu bằng PBKDF2-HMAC-SHA256 600 000 vòng (`PasswordHasher`), **không bao giờ**
ghi bản rõ. Đổi mật khẩu ⇒ **thu hồi mọi phiên**: một mật khẩu đổi mà token cũ vẫn sống
không phải là đổi mật khẩu, mà là đổi tên.

**Tài khoản đầu tiên** không tự tạo được: chạy `dotnet run --project src/WMS.Server --
--create-admin --username <u> --password <p>` một lần, bằng tay, trên máy chủ. Lý do: nếu
tài khoản đầu tiên tự sinh, thì ai tới trước cũng chiếm được quyền quản trị.

**Phát hiện dùng lại token**: nếu một refresh token **đã được xoay** mà xuất hiện trở lại,
đó là dấu hiệu token bị lấy trộm — mọi phiên của tài khoản đó bị thu hồi ngay
(`SessionRules.ShouldRevokeAllSessions`). Một phiên bị thu hồi vì **đăng xuất** thì không
dính — đó là client cũ, không phải trộm cắp.

### 2.3 Vai trò và phạm vi dự án

- Vai trò: **`Admin`** / **`Operator`** — đúng `WMS.Domain.Security.UserRole`.
- Phân quyền phá huỷ giữ **4 verb đóng** (`AccessRules`): `ManageUsers`, `RestoreBackup`,
  `DeleteProject`, `ClearData`. `Admin` có tất cả; `Operator` không có verb nào.
  **Lưu ý quan trọng**: `AccessRules` ở hệ thống cũ **chưa có call site nào** — ở hệ thống mới
  phải nối **từ đầu**, và phải nối **trước** khi có người thứ hai đăng nhập (plan §3.5).
  Vì vậy trong API này, `AccessRules.Can(...)` phải được gọi **trong service**, không chỉ ẩn nút.
- **Phạm vi theo dự án**: mọi endpoint project-scoped kiểm tra user có trong `project_codes`
  không. Ngoài phạm vi ⇒ `403 forbidden` (hoặc `404` nếu không được tiết lộ sự tồn tại).
- Endpoint công ty (`/welders`, `/certificates`, `/suppliers`, `/tasks`) yêu cầu đăng nhập,
  không yêu cầu phạm vi dự án.

### 2.4 `GET /api/v1/me`

```json
{
  "userId": "u-102", "userName": "nva", "displayName": "Nguyễn Văn A", "email": "nva@company.vn",
  "role": "Admin", "orgId": "org-1",
  "projects": [ { "code": "P1234", "name": "Kết cấu nhà xưởng số 1", "role": "Operator" } ],
  "permissions": ["ManageUsers", "RestoreBackup", "DeleteProject", "ClearData"],
  "authentication": { "method": "Windows", "expiresAt": "2026-10-22T17:00:00Z" }
}
```

`projects` là **danh sách dự án được phép** — client dùng nó để dựng bộ chọn dự án và để kiểm
tra trước khi gọi endpoint project-scoped (tiết kiệm một vòng mạng trên điện thoại).

---

## 3. Endpoint theo nhóm nghiệp vụ

Quy ước dùng chung cho mọi nhóm:

- Collection project-scoped: `GET/POST /api/v1/projects/{code}/<resource>`.
- Resource đơn: `GET/PATCH/DELETE /api/v1/<resource>/{id}` (id là global vì 1 database).
- Body ghi luôn có `version` (mô hình B) hoặc không (mô hình A).
- Response list: `{items, total, page, pageSize}`.
- Response ghi: envelope `MutationResult` (§1.8).

### 3.1 Nhóm 1 — Hồ sơ thợ hàn & chứng chỉ

Bảng: `welder` `certificate` `assignment` `register_entry` `welder_employment`
`availability_block` `training_record` `supplier` `attachment`

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/welders` | `status=Active\|Inactive\|Blacklist`, `q=`, `page` | list `welder` | — |
| POST | `/api/v1/welders` | `{name, dob, idNumber, phone, status}` | `201` + welder | `unique_violation` khi trùng CCCD (`idNumber` unique **partial**: rỗng thì không chặn) |
| GET | `/api/v1/welders/{id}` | — | welder + `certificates[]` rút gọn | `not_found` |
| PATCH | `/api/v1/welders/{id}` | `{version, …}` | welder | `conflict` |
| DELETE | `/api/v1/welders/{id}` | `{version}` | `204` | `conflict`; `rejected_by_rule` nếu còn `weld_event` tham chiếu |
| GET | `/api/v1/welders/{id}/certificates` | `status=`, `page` | list certificate | — |
| POST | `/api/v1/welders/{id}/certificates` | `{discipline, process, position, code, ranges, dateOfTest, validUntil, issuerCertNo, wqtRef, origin, …}` | `201` + certificate | `unique_violation` trùng `issuerCertNo` |
| GET | `/api/v1/certificates` | `status=Active\|Expiring Soon\|Expired\|Superseded`, `expiringBefore=`, `process=`, `position=`, `welderId=`, `q=` | list certificate | — |
| GET | `/api/v1/certificates/{id}` | — | certificate | — |
| PATCH | `/api/v1/certificates/{id}` | `{version, …}` | certificate | `conflict` |
| DELETE | `/api/v1/certificates/{id}` | `{version}` | `204` | `rejected_by_rule` nếu đã có `register_entry` |
| GET | `/api/v1/certificates/{id}/standing` | `?on=yyyy-MM-dd` | trạng thái chứng chỉ **tại một ngày** | — |
| GET | `/api/v1/suppliers` | `q=`, `page` | list supplier | — |
| POST | `/api/v1/suppliers` | `{name, contact, phone, email}` | `201` | — |
| PATCH | `/api/v1/suppliers/{id}` | `{version, …}` | supplier | `conflict` |
| GET | `/api/v1/welders/{id}/employment` | — | list `welder_employment` | — |
| POST | `/api/v1/welders/{id}/employment` | `{supplierId, fromDate, toDate, type}` | `201` | `unique_violation` |
| GET | `/api/v1/welders/{id}/availability` | `from=`, `to=` | list `availability_block` | — |
| POST | `/api/v1/welders/{id}/availability` | `{kind, fromDate, toDate, reason}` | `201` | — |
| GET | `/api/v1/welders/{id}/training` | — | list `training_record` | — |
| POST | `/api/v1/welders/{id}/training` | `{course, date, expiresOn, certificateBlobSha256}` | `201` | — |
| GET | `/api/v1/attachments/{id}` | — | metadata attachment (kèm `blobSha256`) | — |
| DELETE | `/api/v1/attachments/{id}` | `{version}` | `204` | — |
| GET | `/api/v1/projects/{code}/assignments` | `status=`, `q=` | list `assignment` (thợ trong dự án) | — |
| POST | `/api/v1/projects/{code}/assignments` | `{welderId, welderNo, mobilizedDate, demobDate}` | `201` | `unique_violation` (`UNIQUE(welder_id)` trong dự án) |
| PATCH | `/api/v1/projects/{code}/assignments/{id}` | `{version, …}` | assignment | `conflict` |
| DELETE | `/api/v1/projects/{code}/assignments/{id}` | `{version}` | `204` | — |
| GET | `/api/v1/projects/{code}/register-entries` | `status=`, `q=`, `page` | list `register_entry` | — |
| POST | `/api/v1/projects/{code}/register-entries` | `{assignmentId, certId, entryNo, origin, registeredDate, statusOverride, revision}` | `201` | `unique_violation` (`UNIQUE(assignment_id, cert_id)`) |
| PATCH | `/api/v1/projects/{code}/register-entries/{id}` | `{version, …}` | register entry | `conflict` |
| DELETE | `/api/v1/projects/{code}/register-entries/{id}` | `{version}` | `204` | — |
| POST | `/api/v1/projects/{code}/register-entries:import` | §4.1 | `201` kết quả import | `import_failed` |
| POST | `/api/v1/projects/{code}/register:export` | §4.2 | `201` + `blobSha256` | `rejected_by_rule` nếu dự án chưa có template |

**Ghi chú nghiệp vụ quan trọng:**

> **Sửa lần này (22/10/2026), khi xây nhóm 1.** Bản đầu của hợp đồng liệt kê
> `Demob/Inactive` là một giá trị của bộ lọc `status` ở `GET /api/v1/certificates`.
> **Điều đó không làm được**, và bản sửa này nói rõ vì sao:
>
> - Bảng `certificate` **không có** cột `status_override`. Cột đó nằm ở
>   `register_entry` — tức là trạng thái demob là quyết định **trong từng dự án**
>   của một chứng chỉ, không phải thuộc tính của chứng chỉ.
> - Một chứng chỉ có thể là demob ở dự án A và vẫn dùng được ở dự án B. Trả
>   "Demob/Inactive" ở endpoint **cấp công ty** sẽ phải trả lời "demob ở dự
>   án nào?" — mà endpoint này không có tham số dự án.
> - `certificate.origin` (`Pre-Qualified` / `New Qualified` / `Re-Qualified`) **không**
> phải là nguồn của trạng thái demob: đó là *cách được cấp*, không phải *tình trạng
> hiện tại*.
>
> ⇒ Endpoint cấp công ty lọc được **4** trạng thái: `Active`, `Expiring Soon`,
> `Expired`, `Superseded`. Trạng thái `Demob/Inactive` thuộc về `register_entry` và
> sẽ xuất hiện ở endpoint của dự án, khi nhóm `register_entry` được xây.
>
> Thứ tự ưu tiên (giống hệt `CertRules.ComputeStatus`):
> `Superseded` ▸ `Expired` ▸ `Expiring Soon` ▸ `Active`.
> `Expiring Soon` là **≤ 30 ngày** (`CertRules.ExpiringSoonDays`), tính theo **ngày
> lịch địa phương** của máy chủ — không phải theo UTC.

**Ghi chú port từ hệ thống cũ (đọc code app cũ, 22/10/2026):**

Những điều dưới đây là **hành vi thật** của app cũ, đọc từ
`native/src/WMS.Infrastructure/Features/People/PeopleService.cs` và
`Features/Certificates/CertificateService.cs`. Chúng được giữ lại, và những chỗ
hệ thống mới **khác** thì nói rõ.

| # | Hệ thống cũ | Hệ thống mới |
|---|---|---|
| 1 | **Không có chức năng xoá thợ, cũng không có xoá chứng chỉ.** Không có method, không có nút; thợ bị vô hiệu bằng `status`, chứng chỉ bị vô hiệu bằng `superseded_by`. Cũng **không có** xoá mềm. | **Có** `DELETE`, theo §1.2 (mô hình B ⇒ xoá mềm + `version`). Đây là một **khả năng mới**, không phải port. Chặn bằng luật: thợ có mối hàn thì không xoá; chứng chỉ đã vào register dự án thì không xoá |
| 2 | `valid_until` **không** do service tính — nó là input bắt buộc; **UI** điền `dateOfTest + 180 ngày`; service **kiểm** đúng 180 ngày, và **chỉ** khi origin ∈ {`New Qualified`, `Re-Qualified`} | **Server tính**: client gửi `validUntil` hoặc bỏ trống; bỏ trống thì server lấy `dateOfTest + 180 ngày` và ghi vào `warnings`. Gửi lệch ⇒ `422` với `validUntil` |
| 3 | `Pre-Qualified` **không** chịu luật 180 ngày | Giữ nguyên. Chứng chỉ kiếm được ở nơi khác thì luật của hệ thống này không áp lên nó |
| 4 | `IssuerValidityYears` (INY-CER → +3 năm, VTU → +2 năm) dùng cho **`expiry_date`** (ngày in trên giấy), **không** dùng cho `valid_until` | Giữ nguyên, và **chỉ gợi ý** khi người dùng không nhập `expiryDate` |
| 5 | `valid_until` và `expiry_date` là **hai ngày tách biệt** | Giữ nguyên — rất dễ gộp nhầm khi port |
| 6 | `certificate.qualified_position` và `certificate.note` **tồn tại trong DB, được export ra Excel, nhưng UI không sửa được** | **Có sửa được** trong form. Bảng register của khách có 2 cột này, nên để không sửa được thì phải sửa bằng tay rồi import lại |
| 7 | `origin` **không** sửa được qua form; chỉ set qua workflow (Re-Qualify) | **Có sửa được**. `OriginText.Canonical` chuẩn hoá; ghi trương lạ thì rơi về `New Qualified` (một lỗi gõ không bao giờ lọt vào DB) |
| 8 | `supplier.code` **thực tế KHÔNG unique** — hằng DDL tạo index nhưng không nơi nào chạy | Schema mới có unique thật ⇒ trùng code là `422 unique_violation` |
| 9 | Tạo thợ từ trang Register **tự động** đưa thợ vào dự án đang mở | **Không tự động.** `POST /api/v1/welders` là thao tác **cấp công ty**; vào dự án là một thao tác riêng (`POST /api/v1/projects/{code}/assignments`). Một thao tác tạo hồ sơ không nên có kèm tác dụng phụ |
| 10 | CCCD **chỉ để cảnh báo**, không chặn ghi | Giữ nguyên. Số CCCD sai cấu trúc trả về trong `warnings`, **không** chặn |
| 11 | Không có `version`, không có `updated_at` trên `welder`/`certificate` | Có cả hai (§1.2) |

**Thông báo lỗi — giữ nguyên văn**, vì người dùng đã đọc quen và key field quyết định ô nào
được tô đỏ:

| key | thông báo |
|---|---|
| `name` | `Name is required.` |
| `dob` | `The date of birth cannot be in the future.` *(luật MỚI — app cũ không có, vì ngày đến dưới dạng text tự do)* |
| `status` | `Status must be Active, Inactive or Blacklist.` |
| `idNumber` | `This identity number already exists in the roster.` · `This identity number already belongs to welder #{id} ({name}).` |
| `welder` | `The certificate holder does not exist in the roster.` |
| `discipline` / `process` / `position` / `code` | `Discipline is required.` · `Process is required.` · `Position is required.` · `Code is required.` |
| `dateOfTest` | `Date of test must be a valid date in YYYY-MM-DD format.` |
| `validUntil` | `Valid until must be on or after the date of test.` · `Valid until must be 180 days after the date of test ({expected}).` |
| `expiryDate` | `Printed expiry date must be a valid date in YYYY-MM-DD format.` |
| `issuerCertNo` | `Certificate number '{n}' already exists — numbers are unique.` |

- `certificate.status` là **tính lúc đọc** (theo `CertRules.TryComputeStatus`), không lưu cột:
  `Superseded` > `Demob/Inactive` > `Expired` > `Expiring Soon` (> 30 ngày) > `Active`.
  Server **không** cho client ghi `status` của chứng chỉ — client chỉ đọc.
- `register_entry.origin` (chứng chỉ vào dự án này dưới diện nào) **khác** `certificate.origin`
  (đạt bằng cách nào) — phải giữ đúng 2 tầng này.
- `register_entry.entryNo` **không** unique (số do client in ra giấy; khi trùng thì nối tiếp
  và cảnh báo — hành vi của `ExcelImportService`).

### 3.2 Nhóm 2 — Bảng sản xuất trục `item`

Bảng: `item` `item_activity` `weld_event`

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/items` | `status=`, `kind=`, `q=`, `system=`, `sort=`, `page` | list item + `activityCount`, `openActivityCount`, `weldCount` | — |
| POST | `/api/v1/projects/{code}/items` | `{code, kind, systemRef, area, drawingNo, drawingRev, description, spec, qtyPlanned, status, folderRel}` | `201` + item | `unique_violation` trùng `code`; `rejected_by_rule` sai luật `ItemRules.Validate` |
| GET | `/api/v1/items/{id}` | — | item + `activities[]` + `welds[]` + `progress` + `warnings[]` | — |
| PATCH | `/api/v1/items/{id}` | `{version, …}` | item | `conflict` |
| DELETE | `/api/v1/items/{id}` | `{version}` | `204` | `conflict`; xoá cascade `item_activity` + `weld_event` |
| GET | `/api/v1/items/{id}/activities` | `kind=`, `status=` | list activity | — |
| POST | `/api/v1/items/{id}/activities` | `{kind, ref, status, plannedDate, actualDate, actorId, notes}` | `201` + activity | `rejected_by_rule` (`ActivityKinds`/`ActivityStatuses` sai) |
| GET | `/api/v1/items/{id}/welds` | `page` | list `weld_event` | — |
| POST | `/api/v1/items/{id}/welds` | `{assignmentId, certId, wpsRevisionId, process, position, jointType, qty, consumable, preheatC, postweldHeatTreatment, weldedDate, result, notes}` | `201` + weld event | `rejected_by_rule` nếu `kind` không nhận weld; **cảnh báo** (không chặn) nếu chứng chỉ không hợp lệ tại ngày hàn |
| GET | `/api/v1/projects/{code}/items/progress` | — | `{total, complete, hold, rejected, completionRate}` | `completionRate` = `null` khi `total = 0` (không phải 0, không phải 100) |
| POST | `/api/v1/projects/{code}/items:import` | §4.1 | `201` | `import_failed` |

**Ghi chú:**

- `item.kind` ∈ `Joint PipeSpool Beam Assembly Nozzle Part Csg`; chỉ `Joint` và `Nozzle` nhận weld
  (`ItemKinds.AcceptsWeld`). Khác ⇒ `rejected_by_rule` (lỗi nhập liệu, không phải xung đột).
- `item.code` được **chuẩn hoá** trước khi lưu (`ItemRules.NormalizeCode`: trim + gộp khoảng
  trắng) ⇒ unique index trên cột thường, không cần `COLLATE NOCASE`.
- `item.folderRel` phải là **đường dẫn tương đối**, không được chứa `..` — server từ chối.
- **Một mối hàn = một `weld_event` + một `item_activity` loại `Weld`** (server tự sinh activity
  kèm theo, client không gửi activity riêng).
- `POST .../welds` là **append-only**: sửa kết quả hàn = `POST` mối hàn mới với `result` mới
  (`Acceptable | Rejected | Repaired`).

### 3.3 Nhóm 3 — NDT & chất lượng

Bảng: `ndt_result` `quality_event` `punch_item`

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/ndt-results` | `itemId=`, `method=RT\|UT\|MT\|PT\|VT\|PMI\|HT\|Other`, `result=`, `reportNo=`, `page` | list `ndt_result` | — |
| GET | `/api/v1/ndt-results/{id}` | — | ndt result | — |
| POST | `/api/v1/projects/{code}/ndt-results` | `{itemId, method, procedure, reportNo, result, acceptanceCode, clause, measurements…}` | `201` + ndt result | `unique_violation` (partial unique `report_no`) |
| POST | `/api/v1/projects/{code}/ndt-results:import` | §4.1 | `201` | `import_failed` |
| GET | `/api/v1/projects/{code}/quality-events` | `eventType=NDT\|Repair\|Reject\|Observation\|Other`, `welderId=`, `jointRef=`, `from=`, `to=` | list `quality_event` | — |
| POST | `/api/v1/projects/{code}/quality-events` | `{welderId, jointRef, eventType, eventDate, …}` | `201` + quality event | `unique_violation` (`UNIQUE(welder_id, joint_ref, event_type, event_date)`) |
| GET | `/api/v1/projects/{code}/punch-items` | `status=Open\|InProgress\|Closed\|Void`, `ndtResultId=`, `page` | list `punch_item` | — |
| POST | `/api/v1/projects/{code}/punch-items` | `{ndtResultId, itemId, description, dueDate, owner, …}` | `201` + punch item | `unique_violation` (partial unique theo `ndt_result_id`) |
| GET | `/api/v1/punch-items/{id}` | — | punch item | — |
| PATCH | `/api/v1/punch-items/{id}` | `{version, status, …}` | punch item | `conflict` |
| DELETE | `/api/v1/punch-items/{id}` | `{version}` | `204` | — |

**Ghi chú:** `ndt_result.result` ∈ `Accept Pending Reject Repair Rework`; nhóm `Unresolved`
(`Pending Reject Repair Rework`) làm item **chưa** hoàn thành, bất kể `item.status` nói gì
(đây là điểm hai bản cũ từng lệch nhau — server phải dùng đúng `TraceRules.IsComplete`).
Nếu RT bị Reject, mối hàn chỉ hoàn thành khi có lần sửa được Accept.

### 3.4 Nhóm 4 — Bản vẽ & truy xuất

Bảng: `drawing` `item_drawing` `weld_map_row` `qac_import_batch` `qac_source_row`

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/drawings` | `number=`, `revision=`, `status=Current\|Superseded\|Void\|ForConstruction\|ForReview`, `q=` | list drawing | — |
| GET | `/api/v1/drawings/{id}` | — | drawing + `supersedesId` + `blobSha256` | — |
| POST | `/api/v1/projects/{code}/drawings` | `{number, revision, title, status, fileBlobSha256, supersedesId}` | `201` + drawing | `unique_violation` (`UNIQUE(number, revision)`) |
| PATCH | `/api/v1/drawings/{id}` | `{version, …}` | drawing | `conflict` |
| GET | `/api/v1/items/{id}/drawings` | `role=Fabrication\|Assembly\|Detail\|Reference` | list `item_drawing` | — |
| POST | `/api/v1/items/{id}/drawings` | `{drawingId, role}` | `201` | `unique_violation` (`UNIQUE(item_id, drawing_id, role)`) |
| DELETE | `/api/v1/items/{id}/drawings/{drawingId}` | `{version}` | `204` | — |
| GET | `/api/v1/projects/{code}/weld-map-rows` | `drawingNo=`, `jointNo=`, `page` | list `weld_map_row` (34 cột canonical + `extraJson`) | — |
| POST | `/api/v1/projects/{code}/weld-map-rows:import` | §4.1 | `201` | `import_failed` |
| POST | `/api/v1/projects/{code}/weld-map:export` | §4.2 | `201` + `blobSha256` | `rejected_by_rule` nếu chưa có template |
| GET | `/api/v1/projects/{code}/qac-batches` | `kind=BOM\|WeldMap`, `page` | list `qac_import_batch` | — |
| GET | `/api/v1/qac-batches/{id}/rows` | `page` | list `qac_source_row` (cột lạ ở `fieldsJson`) | — |

**Ghi chú:**

- `drawing` là **một dòng cho mỗi revision** (`UNIQUE(number, revision)`), không phải một cột
  `revision` trên bản vẽ. `supersedesId` nối các revision.
- Import Weld Map là **merge, không phải replace** (một mối thiếu trong file không chứng minh
  mối đó bị xoá). Cột `WMID` lạ là **lỗi**, không fallback sang khoá tự nhiên.
- `qac_import_batch` là **snapshot append-only** của file BOM/WeldMap khách gửi; dedupe theo
  `(sha256, mappingRevision)`. Cột lạ được giữ nguyên trong `fieldsJson` — không bỏ.

### 3.5 Nhóm 5 — Vật tư & truy xết heat

Bảng: `material_item` `material_allocation` (thay cho `material_issue` cũ — §7.1 D9)

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/materials` | `heatNo=`, `grade=`, `supplierId=`, `q=` | list `material_item` | — |
| POST | `/api/v1/projects/{code}/materials` | `{heatNo, mtcNo, description, grade, spec, size, qty, unit, supplierId, receivedDate, location, mtcBlobSha256}` | `201` + material | `unique_violation` (unique `heat_no`) |
| GET | `/api/v1/materials/{id}` | — | material | — |
| PATCH | `/api/v1/materials/{id}` | `{version, …}` | material | `conflict` |
| GET | `/api/v1/materials/{id}/allocations` | `page` | list item đã dùng heat này | — |
| POST | `/api/v1/materials/{id}/allocations` | `{itemId, qty}` | `201` | `unique_violation` (`UNIQUE(material_id, item_id)`) |
| DELETE | `/api/v1/materials/{id}/allocations/{itemId}` | `{version}` | `204` | — |
| GET | `/api/v1/items/{id}/materials` | — | list vật tư của món | — |
| POST | `/api/v1/projects/{code}/materials:import` | §4.1 | `201` | `import_failed` |

**Ghi chú:** đây là câu trả lời cho *"còn mối nào dùng heat 4471-B"* — `GET
/api/v1/materials/{id}/allocations` trả về đúng danh sách mối hàn. `mtcBlobSha256` trỏ tới file
MTC đã upload lên server (PWA chụp/scan MTC rồi đính kèm).

### 3.6 Nhóm 6 — ITP & nghiệm thu

Bảng: `itp_document` `itp_line` `itp_signoff`

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/itp-documents` | `code=`, `status=`, `page` | list `itp_document` | — |
| GET | `/api/v1/itp-documents/{id}` | — | itp document + `lines[]` | — |
| POST | `/api/v1/projects/{code}/itp-documents` | `{code, title, rev, status, issuedDate}` | `201` + itp document | `unique_violation` (`code`,`rev`) |
| PATCH | `/api/v1/itp-documents/{id}` | `{version, …}` | itp document | `conflict` |
| GET | `/api/v1/itp-documents/{id}/lines` | `stage=`, `status=` | list `itp_line` | — |
| POST | `/api/v1/itp-documents/{id}/lines` | `{itemNo, activityKind, stage, acceptanceCriteria, status}` | `201` + itp line | `rejected_by_rule` (`stage` sai) |
| PATCH | `/api/v1/itp-lines/{id}` | `{version, …}` | itp line | `conflict` |
| DELETE | `/api/v1/itp-lines/{id}` | `{version}` | `204` | — |
| GET | `/api/v1/projects/{code}/itp-signoffs` | `lineId=`, `itemId=`, `status=Pending\|Passed\|Failed\|N/A\|Waived` | list `itp_signoff` | — |
| GET | `/api/v1/itp-signoffs/{id}` | — | itp signoff | — |
| POST | `/api/v1/projects/{code}/itp-signoffs` | `{lineId, itemId, status, signedBy, signedDate, evidenceBlobSha256, notes}` | `201` + signoff | `unique_violation` (`UNIQUE(itp_line_id, item_id)`) |
| PATCH | `/api/v1/itp-signoffs/{id}` | `{version, status, signedBy, signedDate, evidenceBlobSha256}` | itp signoff | `conflict` |

**Ghi chú:** `itp_signoff` là **mô hình B** (xem §1.2 và cảnh báo §7.2). `stage` ∈
`Fabrication | HoldPoint | Witness | Review` — `HoldPoint` là điểm dừng bắt buộc, client nên
hiển thị cảnh báo khi activity tương ứng chưa `Passed`.

### 3.7 Nhóm 7 — HSE

Bảng: `permit` `toolbox_talk` `hse_event`

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/permits` | `status=Open\|Closed\|Expired`, `kind=HotWork\|ConfinedSpace\|WorkingAtHeight\|Excavation`, `area=`, `from=`, `to=` | list permit | — |
| GET | `/api/v1/permits/{id}` | — | permit | — |
| POST | `/api/v1/projects/{code}/permits` | `{permitNo, kind, area, validFrom, validTo, issuedBy, notes}` | `201` + permit | `unique_violation` (`permit_no`) |
| PATCH | `/api/v1/permits/{id}` | `{version, …}` | permit | `conflict` |
| GET | `/api/v1/projects/{code}/toolbox-talks` | `area=`, `from=`, `to=` | list toolbox talk | — |
| POST | `/api/v1/projects/{code}/toolbox-talks` | `{topic, area, talkDate, attendees, notes}` | `201` + toolbox talk | `validation_failed` (`attendees` ≥ 0) |
| GET | `/api/v1/projects/{code}/hse-events` | `kind=Incident\|NearMiss\|Observation`, `area=`, `from=`, `to=`, `closed=` | list hse event | — |
| GET | `/api/v1/hse-events/{id}` | — | hse event | — |
| POST | `/api/v1/projects/{code}/hse-events` | `{eventDate, kind, area, description, severity, action, closed}` | `201` + hse event | `rejected_by_rule` (`kind` sai) |
| PATCH | `/api/v1/hse-events/{id}` | `{version, action, closed, …}` | hse event | `conflict` |

**Ghi chú:** HSE **không** gắn vào trục `item` (permit theo khu vực + thời gian, không theo mối
hàn) — vì vậy không có endpoint nào ở nhóm này chứa `itemId`.

### 3.8 Nhóm 8 — Nghiệm thu & thanh toán

Bảng: `milestone`

> ### ⚠ `milestone` là **server-only**
>
> **KHÔNG có endpoint ghi cho client.** Mọi `POST` / `PATCH` / `DELETE` lên `/milestones`
> trả `405 method_not_allowed` với `Allow: GET`.
> Lý do (plan §3.2): *"Số tiền không thể bị ghi từ máy cũ"* — `milestone` chứa `weightPct`,
> `amount`, `invoiceNo`, `paidAmount`. Số tiền do **server** tính/giữ, client chỉ đọc.
> Việc cập nhật milestone là thao tác của người quản lý dự án qua kênh kiểm soát riêng
> (import từ hồ sơ quyết toán) — **không nằm trong hợp đồng API này** (§7.2 Q4).

| Method | Path | Query / Body chính | Response | Ghi chú |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/milestones` | `status=`, `page` | list milestone | Chỉ đọc |
| GET | `/api/v1/milestones/{id}` | — | milestone | Chỉ đọc |
| GET | `/api/v1/projects/{code}/acceptance/summary` | — | Khối lượng nghiệm thu = số item `Complete` × `qtyPlanned`, cộng lại theo `weightPct` | Chỉ đọc |
| GET | `/api/v1/projects/{code}/acceptance/items` | `status=`, `page` | Danh sách item được tính vào khối lượng nghiệm thu | Chỉ đọc |
| POST/PATCH/DELETE | `/api/v1/projects/{code}/milestones…` | — | — | **`405 method_not_allowed`** |

### 3.9 Nhóm 9 — Hồ sơ & báo cáo

Bảng: `task` `export_log` (+ `qac_import_batch`/`qac_source_row` đã ở §3.4)

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/tasks` | `projectCode=`, `status=`, `dueBefore=`, `assignee=`, `page` | list task (công ty-wide) | — |
| POST | `/api/v1/tasks` | `{title, notes, dueDate, folderRel, projectCode, assigneeId}` | `201` + task | `validation_failed` nếu `dueDate` không phải ngày ISO |
| GET | `/api/v1/tasks/{id}` | — | task | — |
| PATCH | `/api/v1/tasks/{id}` | `{version, …}` | task | `conflict` |
| DELETE | `/api/v1/tasks/{id}` | `{version}` | `204` | — |
| GET | `/api/v1/projects/{code}/export-logs` | `page` | list `export_log` (mỗi lần xuất Excel/Weld Map) | Append-only, không có endpoint ghi |
| GET | `/api/v1/projects/{code}/reports` | — | Danh sách loại báo cáo server có thể dựng | — |
| POST | `/api/v1/projects/{code}/reports/{reportKey}:generate` | `{filters, format}` | `201` + `{blobSha256, fileName, sizeBytes}` | `rejected_by_rule` nếu `reportKey` lạ |
| GET | `/api/v1/projects/{code}/register-template` | — | metadata template đang dùng (`blobSha256`, `sourceFileName`, `rev`) | — |
| PUT | `/api/v1/projects/{code}/register-template` | `{fileBlobSha256, sourceFileName}` | `200` + metadata mới | `validation_failed` nếu file không phải `.xlsx` |

`reportKey` được định nghĩa sẵn (server trả về danh sách ở `GET .../reports`):
`register` (file register của khách) · `weldMap` · `itemRegister` · `certificateExpiry` ·
`projectDossier` (ZIP hồ sơ) · `itemCard` (PDF card thợ).

---

## 4. Endpoint đặc biệt

### 4.1 Nhập hàng loạt (`…:import`) — all-or-nothing

Cùng một hợp đồng cho 5 endpoint: `register-entries:import` · `items:import` ·
`weld-map-rows:import` · `ndt-results:import` · `materials:import`.

**Request** — hai nguồn dữ liệu, server **tự parse** (Wave 1: import/export Excel chạy trên server):

```http
POST /api/v1/projects/P1234/items:import
Authorization: Bearer …
Idempotency-Key: 6f1b0c1e-1f2a-4a5b-9c3d-7e8f9a0b1c2d
Content-Type: application/json
```

```json
{
  "source": { "kind": "Excel", "fileBlobSha256": "9b2c…", "sheetName": "Items", "mappingRevision": 2 },
  "mode": "AllOrNothing",
  "rows": null
}
```

- `source.kind` ∈ `Excel` | `Csv` | `Json` | `QacBatch`.
- Nếu `rows` là `null` ⇒ server đọc file từ blob và parse (đường chuẩn cho `.xlsx`).
  Nếu `rows` là mảng ⇒ client đã parse (hỗ trợ `Json`; giữ cho client không cần ClosedXML).
- `mode` mặc định **`AllOrNothing`**. `SkipDuplicates` là tuỳ chọn, phải được client bật tường minh.

**Response — thành công (201):**

```json
{
  "data": { "inserted": 120, "skipped": 0, "total": 120 },
  "outcome": "Committed", "operationId": "op_01HQ2…",
  "fieldErrors": {}, "rowErrors": [], "warnings": [],
  "userMessage": "Đã nhập 120 mã hàn."
}
```

**Response — thất bại (422 `import_failed`), KHÔNG có dòng nào được ghi:**

```json
{
  "error": {
    "code": "import_failed",
    "message": "Import thất bại: 3 dòng có lỗi. Không có dữ liệu nào được ghi.",
    "rowErrors": [
      { "row": 7,  "field": "code", "code": "unique_violation", "message": "Mã S-14-203-A đã tồn tại trong dự án." },
      { "row": 12, "field": "kind", "code": "rejected_by_rule", "message": "Item kind không hợp lệ." },
      { "row": 19, "field": "qtyPlanned", "code": "validation_failed", "message": "Số lượng phải lớn hơn 0." }
    ]
  }
}
```

Quy tắc bắt buộc:

- `row` là **số dòng trong file** (1-based, tính cả dòng header ⇒ dòng tính = `row` trong sheet + 1).
- Server **validate toàn bộ** trước, thu thập **mọi** lỗi rồi mới quyết định ghi hay không.
  Không dừng ở lỗi đầu tiên.
- `AllOrNothing` ⇒ **một transaction**: có 1 dòng lỗi là **0 dòng** được ghi. Đây là hành vi
  bắt buộc từ hệ thống cũ (một weld map 4 000 dòng lỗi dòng 2 000 không được để lại dự án nửa vời).
- Trùng mã **có sẵn trong dự án** ⇒ `unique_violation` (lỗi dòng), không phải bỏ qua âm thầm.
  Chỉ `SkipDuplicates` mới bỏ qua — và khi đó dòng bị bỏ qua được đếm vào `skipped` và ghi `warnings`.
- Trùng mã **trong chính file** ⇒ lỗi dòng (`unique_violation`), không phải lỗi 500.
- `fieldErrors` của envelope lỗi dùng khoá `<row>.<field>` (vd. `"7.code"`), để client nhảy
  thẳng tới ô trong bảng lỗi.
- Giới hạn cứng (giữ từ hệ thống cũ): sheet **> 50 000 dòng** ⇒ `413 payload_too_large`;
  ô **> 32 767 ký tự** ⇒ abort kèm số dòng/cột.
- Import là **đồng bộ**. Nếu cần mô hình job (202 + polling) thì đó là thay đổi hợp đồng — xem §7.2.

### 4.2 Xuất Excel (`:export`) — server điền vào mẫu của khách

Mẫu nằm **trên server**: cột `register_template` (JSONB) và `weld_map_template` (JSONB) trên
bảng `project` — tương đương key `registerTemplate` / `weldMap` mà `project.json` cũ đang giữ.

```http
POST /api/v1/projects/P1234/register:export
Idempotency-Key: 2c9f…   (tuỳ chọn — xuất là read-only, nhưng cho phép idempotent để client gửi lại an toàn)
```

```json
{
  "filters": { "discipline": "Pressure", "certNoPrefix": "P1" },
  "rev": 6
}
```

**Response (201):**

```json
{
  "data": {
    "blobSha256": "c41f…", "fileName": "Register-P1234-rev6.xlsx", "sizeBytes": 84213, "rev": 6
  },
  "outcome": "Committed", "operationId": "op_…",
  "userMessage": "Đã dựng file register rev 6."
}
```

**Luồng đầy đủ (3 bước):**

1. **Browser tải file về.** Client gọi `GET /api/v1/blobs/{sha256}?disposition=attachment&filename=Register-P1234-rev6.xlsx`
   ⇒ trình duyệt tải về máy người dùng.
2. **Nếu cần sửa:** người dùng mở file bằng Excel, sửa, rồi **upload lại**:
   `POST /api/v1/blobs` (file → `blobSha256`), sau đó
   `POST /api/v1/projects/P1234/register-entries:import` với
   `source = { kind: "Excel", fileBlobSha256: "<sha256 mới>" }`.
3. **Server** parse bằng **chính parser** của import (để map cột không thể lệch), ghi
   `export_log` (rev, discipline, filename, rowCount, template), tăng `rev` của project.

Quy tắc:

- **Không có template ⇒ từ chối**, không fallback (`422 rejected_by_rule`): "Dự án chưa có
  file mẫu của khách. Hãy tải mẫu lên trước.".
- Cột được map theo **TÊN HEADER**; **hai cột cùng vai trò là lỗi**, không phải "lấy cột trái".
- Chỉ xoá `Contents` khi điền ⇒ **style của khách sống**.
- Xuất xong mới tăng `rev` và ghi `export_log`. File ghi ra temp rồi verify trước khi chốt.
- Server dựng workbook; **client không cần ClosedXML** (Wave 3: "mẫu nằm trên server, export trả file về máy").
- Muốn dùng mẫu khác: `PUT /api/v1/projects/{code}/register-template` (file `.xlsx` đã upload lên blob).
- Weld Map dùng đúng luật này với `POST /api/v1/projects/{code}/weld-map:export`.

### 4.3 Blob — lưu file, content-addressed

DB **không** chứa BLOB. Server lưu file trên file share theo `sha256`; DB giữ
`sha256` + `sizeBytes` + `contentType` + `fileName`.

**Đọc:**

| Method | Path | Mô tả |
|---|---|---|
| GET | `/api/v1/blobs/{sha256}` | Trả nội dung file. `?disposition=attachment&filename=…` để tải về. `Cache-Control: public, max-age=31536000, immutable` |
| HEAD | `/api/v1/blobs/{sha256}` | Chỉ metadata: `sizeBytes`, `contentType`, `exists`. Dùng để kiểm tra cache cục bộ |

**Ghi — 2 đường:**

1. **Một lần** (file ≤ 4 MB): `POST /api/v1/blobs` với `multipart/form-data`, field `file`,
   kèm `Idempotency-Key`. Trả `201 { sha256, sizeBytes, contentType, deduplicated }`.
2. **Chunk + resume** (file lớn, mạng yếu — **bắt buộc cho PWA ở hiện trường**):

```http
POST /api/v1/blobs/uploads
{ "fileName": "ndt-rt-0012.jpg", "contentType": "image/jpeg", "sizeBytes": 8123456 }
→ 201 { "uploadId": "u_7f3a…", "chunkSize": 4194304, "receivedBytes": 0, "expiresAt": "…" }
```

```http
PATCH /api/v1/blobs/uploads/{uploadId}
Content-Range: bytes 0-4194303/8123456
Content-Type: application/octet-stream
→ 204  (+ header Upload-Offset: 4194304)
```

```http
POST /api/v1/blobs/uploads/{uploadId}:complete
{ "sha256": "<tuỳ chọn: hash client đã tính>" }
→ 201 { "sha256": "…", "sizeBytes": 8123456, "contentType": "image/jpeg", "state": "stored" }
```

- `chunkSize` = **4 MB** (4 194 304 byte) — server trả giá trị này, client **không** hard-code.
- **Resume**: client lưu `uploadId` + `receivedBytes`; khi mất mạng, `GET`/kiểm tra offset
  (qua header `Upload-Offset` của response cuối, hoặc `HEAD /api/v1/blobs/uploads/{uploadId}`)
  rồi gửi tiếp từ đó — **không tải lại từ đầu**.
- Upload hết hạn (`expiresAt`, mặc định 24 h) ⇒ phần tử file tạm bị dọn.
- **Content-addressed ⇒ tự dedupe**: nếu `sha256` đã tồn tại, server trả `200` với blob cũ
  (`deduplicated: true`) và **xoá file tạm**. Upload ảnh trùng không tốn dung lượng.
- Kiểm tra nội dung theo **magic bytes** (PDF phải có `%PDF-` trong 1 KB đầu; ảnh nhận theo
  magic bytes) — **không** tin vào tên file hay `Content-Type` do client gửi.
- `DELETE /api/v1/blobs/uploads/{uploadId}` — huỷ upload đang dở.
- **Không có `DELETE /api/v1/blobs/{sha256}`**: blob là bất biến và có thể đang được tham chiếu.
  Xoá file vật lý = thao tác quản trị server, ngoài hợp đồng này.

**Gắn blob vào dữ liệu:** client upload trước (nhận `sha256`), rồi ghi `sha256` vào ô của
dòng (vd. `attachment.blobSha256`, `drawing.fileBlobSha256`, `material_item.mtcBlobSha256`,
`itp_signoff.evidenceBlobSha256`).

### 4.4 Cảnh báo & thông báo — **do server gửi**

> **Khác biệt căn bản so với app cũ.** App cũ có timer cục bộ trong máy (`NotificationService`,
> `notification_history`, kiểm tra mỗi lần mở app). Hệ thống mới **không** có timer cục bộ:
> **server chủ động gửi** thông báo qua **Web Push (VAPID)**. Client chỉ nhận — không tự quét.

| Method | Path | Mô tả |
|---|---|---|
| GET | `/api/v1/alerts` | Danh sách cảnh báo **đang mở**: `?type=CertificateExpiring\|CertificateExpired\|TaskDue\|PermitExpiring\|ItpHoldPointDue&severity=&projectCode=&page=` |
| POST | `/api/v1/alerts/{alertKey}:acknowledge` | Ghi nhận "đã xem" (idempotent) |
| GET | `/api/v1/notifications` | Lịch sử đã gửi (thay cho `notification_history`) |
| POST | `/api/v1/push-subscriptions` | Đăng ký endpoint Web Push của thiết bị |
| DELETE | `/api/v1/push-subscriptions/{id}` | Huỷ đăng ký (khi user logout hoặc gỡ PWA) |

Shape của một alert:

```json
{
  "id": "a_01HQ…", "alertKey": "CertificateExpiring:cert-1234:2026-11-01",
  "type": "CertificateExpiring", "severity": "Warning", "projectCode": "P1234",
  "entityType": "certificate", "entityId": 1234,
  "title": "Chứng chỉ PQR-2024-0117 sắp hết hạn",
  "message": "Chứng chỉ hết hạn 01/11/2026 (còn 10 ngày).",
  "dueDate": "2026-11-01", "createdAt": "2026-10-22T02:00:00Z",
  "acknowledgedAt": null, "acknowledgedBy": null
}
```

- `alertKey` là **chuỗi ổn định** ⇒ acknowledge idempotent, và client có thể so sánh để
  biết cái nào là mới.
- Ngưỡng "sắp hết hạn" = **30 ngày** (`CertRules.ExpiringSoonDays`), lấy từ server, không hard-code ở client.
- **Cơ chế server:** một job định kỳ trên server (không phải timer của client) quét
  chứng chỉ / task / permit, tạo alert, rồi đẩy Web Push tới các thiết bị đã đăng ký.
  `GET /api/v1/alerts` vẫn được giữ để client **poll khi mở app** (fallback khi push bị chặn).
- PWA cần: service worker + `PushManager` + `Notification` permission. Nếu user từ chối
  quyền, app **không** được tự bật lại — chỉ hiện cảnh báo trong app.

---

## 5. Hợp đồng cho app PWA

Ba điều kiện ở plan §3.4 map thẳng thành ba cơ chế dưới đây:

| Plan §3.4 | Cơ chế |
|---|---|
| **C1** — phải là PWA | manifest + service worker (ngoài phạm vi API) |
| **C2** — hàng chờ ghi + hàng chờ tải file | §5.1 (hàng chờ ghi) + §4.3 (chunked upload) |
| **C3** — mọi file đính kèm phải lên server | §4.3 + §5.2 (cache tài liệu) |

### 5.1 Hàng chờ ghi cục bộ (offline write queue)

App giữ hàng chờ trong **IndexedDB** (`db: wms`, `store: outbox`). Khi mất mạng, thao tác ghi
**không** bị ném đi mà được xếp vào hàng chờ; khi có mạng, app gửi lại.

**Bản ghi hàng chờ (mỗi mục = MỘT thao tác ghi):**

```ts
type OutboxEntry = {
  clientOperationId: string;   // UUID v4 — khoá idempotent
  method: "POST" | "PATCH" | "DELETE";
  path: string;                // vd. "/api/v1/projects/P1234/items/412"
  body: unknown;               // JSON, đã kèm "version" của lúc xếp hàng
  createdAt: string;           // ISO
  attempts: number;
  state: "pending" | "sending" | "done" | "failed";
  lastError?: { code: string; message: string };
  baseVersion?: number;        // version lúc client đọc dòng
};
```
**Quy tắc bắt buộc:**

1. **Mỗi mục mang `clientOperationId` (UUID)**. Header `Idempotency-Key: <clientOperationId>`
   kèm mọi request. **Gửi lại không tạo trùng** — server trả response cũ + `Idempotent-Replay: true`.
2. **Thứ tự gửi: FIFO theo `createdAt`**, trong từng tài nguyên. Vì server là nguồn sự thật và
   mọi ghi đều có `version`, thứ tự sai sẽ ra `409` chứ không làm hỏng dữ liệu.
3. **Mỗi mục hàng chờ ánh xạ đúng MỘT endpoint.** Bảng ánh xạ:

   | Thao tác trong app | Method + Path | Ghi chú |
   |---|---|---|
   | Ghi NDT kèm ảnh | `POST /api/v1/projects/{code}/ndt-results` | ảnh upload **trước** qua `POST /api/v1/blobs` (mô hình chunk) rồi mới POST dòng |
   | Ghi mối hàn | `POST /api/v1/items/{id}/welds` | |
   | Ghi hoạt động | `POST /api/v1/items/{id}/activities` | |
   | Sửa trạng thái món | `PATCH /api/v1/items/{id}` | body kèm `version` |
   | Đăng ký chứng chỉ | `POST /api/v1/projects/{code}/register-entries` | |
   | Ký ITP | `POST /api/v1/projects/{code}/itp-signoffs` | |
   | Nhập Excel | `POST /api/v1/projects/{code}/items:import` | **phải** chạy qua chunk upload rồi import bằng `fileBlobSha256` |
   | Chụp ảnh hiện trường | `POST /api/v1/blobs/uploads` (+`:complete`) | xem §5.3 |

4. **Upload file là một mục hàng chờ riêng**, phải **hoàn tất trước** mục ghi dòng tham chiếu nó.
   Nếu chưa xong ⇒ mục ghi dòng phải **chờ**, không được gửi với `sha256` chưa có.
5. **Xử lý `409` khi replay:** mục hàng chờ bị đánh dấu `failed` với `lastError.code = "conflict"`,
   kèm `error.conflict.current` để UI hiện "đã có người sửa" và cho user chọn
   *ghi đè* (đọc `current.version` rồi gửi lại) hoặc *bỏ qua*. **Không tự merge.**
6. **Retry:** lỗi mạng / 5xx / 429 ⇒ backoff (1s, 2s, 4s… tối đa 5 phút) và thử lại vô hạn.
   Lỗi 4xx khác (trừ 409) ⇒ `failed`, **không** thử lại mù — cần người dùng sửa.
7. **Không bao giờ xoá mục hàng chờ khi chưa chắc server đã nhận.** Chỉ xoá khi nhận 2xx
   (hoặc 2xx replay) **hoặc** khi server trả 404 cho chính thao tác đó (đã bị ai xoá).
8. `clientOperationId` được sinh **một lần** khi xếp hàng và **giữ nguyên** qua mọi lần gửi lại.

### 5.2 Cache tài liệu đã mở (Cache Storage API)

App cache blob đã mở để **đọc lại khi mất mạng** (plan C3).

- Dùng **Cache Storage API** (không phải IndexedDB) cho **nội dung file**:
  - Tên cache: `wms-blobs-v1`.
  - Key: **chính URL** `GET /api/v1/blobs/{sha256}`.
  - Chỉ cache response `200` có `Content-Type` bắt đầu bằng `image/`, `application/pdf`,
    `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet` (và `text/plain`).
- **Điều kiện bắt buộc:** chỉ cache khi **fetch thành công** ⇒ tức user **có quyền đọc** blob đó.
  Không cache 403/404.
- **Quy tắc xoá cache:**
  1. **LRU theo người dùng**: client ghi `lastAccessedAt` vào index trong IndexedDB
     (`store: blobCacheIndex`, key = `sha256`). Khi tổng dung lượng vượt **200 MB** hoặc
     vượt **500 entry**, xoá entry có `lastAccessedAt` cũ nhất cho tới khi còn dưới ngưỡng.
  2. **Server nói file không còn**: khi `HEAD /api/v1/blobs/{sha256}` trả `404` (file bị dọn
     trên server), client **xoá** entry cache tương ứng.
  3. **Logout / đổi user**: xoá **toàn bộ** `wms-blobs-v1` và `blobCacheIndex` — dữ liệu của
     người trước không được đọc lại bởi người sau.
  4. Xoá cache **không** làm mất dữ liệu: blob luôn còn trên server, chỉ mất bản sao cục bộ.
- **Không cache** response JSON của API (chứa dữ liệu nghiệp vụ và dữ liệu kiểm soát quyền).
  Muốn đọc lại khi offline thì dùng **read-model cục bộ** trong IndexedDB (tuỳ chọn), gắn
  `fetchedAt` và cờ `stale`; mọi màn hình phải hiển thị "dữ liệu cũ từ <giờ>".
- `sha256` là khoá bất biến ⇒ **cache hit là cache đúng**, không cần kiểm tra lại nội dung.
  Nhưng nếu server cho phép xoá file thì bắt buộc revalidate theo quy tắc 2.

### 5.3 Camera

- PWA dùng `<input type="file" accept="image/*" capture="environment">` (mở camera sau).
  Không dùng `getUserMedia` để chụp — thuận tiện hơn trên điện thoại cũ, màn hình nhỏ, đeo găng tay.
- Ảnh nén **phía client** trước khi upload (JPEG, cạnh dài ≤ 1 600 px, chất lượng ~0.8) —
  giảm số byte truyền trong mạng yếu. **Hash `sha256` phải tính trên bytes thực sự gửi đi.**
- Upload qua **luồng chunk 4 MB** (§4.3). Ảnh NDT hiện trường thường < 4 MB ⇒ đi qua
  `POST /api/v1/blobs` một lần là đủ; file lớn thì tự động chia chunk.
- Server kiểm tra **magic bytes** (ảnh nhận theo magic bytes) — ảnh HEIC từ iPhone phải được
  chuyển JPEG ở client, nếu không server sẽ trả `422`.
- Sau khi có `sha256`, client ghi vào dòng nghiệp vụ (`ndt_result.evidenceBlobSha256`,
  `itp_signoff.evidenceBlobSha256`, `attachment.blobSha256`).

---

## 6. Bảng tổng hợp — mọi endpoint (checklist implement)

`{code}` = mã dự án (không phân biệt hoa thường) · `{id}` = id số · `{sha256}` = hash hex ·
`{kind}` = loại template · `{reportKey}` = loại báo cáo · `{alertKey}` = khoá cảnh báo ổn định ·
`{uploadId}` = id phiên upload.

| # | Method | Path | Mô tả 1 dòng | Nhóm | Nguồn (bảng/cơ chế) |
|---|---|---|---|---|---|
| 1 | POST | `/api/v1/auth/login` | Đổi code/assertion OIDC → access token | Auth | plan §3.2 |
| 2 | POST | `/api/v1/auth/refresh` | Đổi refresh token → access token mới | Auth | plan §3.2 |
| 3 | POST | `/api/v1/auth/logout` | Thu hồi refresh token | Auth | plan §3.2 |
| 4 | GET | `/api/v1/me` | User + vai trò + phạm vi dự án + quyền | Auth | plan §3.2 |
| 5 | GET | `/api/v1/projects` | Danh sách dự án user được phép | Auth | `project` |
| 6 | GET | `/api/v1/projects/{code}` | Chi tiết dự án (code, name, client, template, rev) | Auth | `project` |
| 7 | PATCH | `/api/v1/projects/{code}` | Sửa thông tin dự án | Auth | `project` |
| 8 | GET | `/api/v1/projects/{code}/progress` | Roll-up tiến độ toàn dự án | Auth | `item` |
| 9 | GET | `/api/v1/projects/{code}/register-template` | Metadata mẫu register | Nhóm 9 | `project.register_template` |
| 10 | PUT | `/api/v1/projects/{code}/register-template` | Đặt mẫu register mới (từ blob) | Nhóm 9 | `project.register_template` |
| 11 | GET | `/api/v1/welders` | Danh sách thợ (công ty) | Nhóm 1 | `welder` |
| 12 | POST | `/api/v1/welders` | Thêm thợ | Nhóm 1 | `welder` |
| 13 | GET | `/api/v1/welders/{id}` | Hồ sơ thợ + chứng chỉ rút gọn | Nhóm 1 | `welder` |
| 14 | PATCH | `/api/v1/welders/{id}` | Sửa thợ (version) | Nhóm 1 | `welder` |
| 15 | DELETE | `/api/v1/welders/{id}` | Xoá mềm thợ (version) | Nhóm 1 | `welder` |
| 16 | GET | `/api/v1/welders/{id}/certificates` | Chứng chỉ của một thợ | Nhóm 1 | `certificate` |
| 17 | POST | `/api/v1/welders/{id}/certificates` | Thêm chứng chỉ | Nhóm 1 | `certificate` |
| 18 | GET | `/api/v1/certificates` | Tra cứu chứng chỉ (lọc status, ngày hết hạn) | Nhóm 1 | `certificate` |
| 19 | GET | `/api/v1/certificates/{id}` | Chi tiết chứng chỉ | Nhóm 1 | `certificate` |
| 20 | PATCH | `/api/v1/certificates/{id}` | Sửa chứng chỉ (version) | Nhóm 1 | `certificate` |
| 21 | DELETE | `/api/v1/certificates/{id}` | Xoá chứng chỉ (version) | Nhóm 1 | `certificate` |
| 22 | GET | `/api/v1/certificates/{id}/standing` | Trạng thái chứng chỉ tại một ngày | Nhóm 1 | `certificate` |
| 23 | GET | `/api/v1/suppliers` | Danh sách nhà cung cấp | Nhóm 1 | `supplier` |
| 24 | POST | `/api/v1/suppliers` | Thêm nhà cung cấp | Nhóm 1 | `supplier` |
| 25 | PATCH | `/api/v1/suppliers/{id}` | Sửa nhà cung cấp (version) | Nhóm 1 | `supplier` |
| 26 | GET | `/api/v1/welders/{id}/employment` | Lịch sử việc làm | Nhóm 1 | `welder_employment` |
| 27 | POST | `/api/v1/welders/{id}/employment` | Thêm hợp đồng | Nhóm 1 | `welder_employment` |
| 28 | GET | `/api/v1/welders/{id}/availability` | Khoảng không sẵn sàng | Nhóm 1 | `availability_block` |
| 29 | POST | `/api/v1/welders/{id}/availability` | Thêm khoảng không sẵn sàng | Nhóm 1 | `availability_block` |
| 30 | GET | `/api/v1/welders/{id}/training` | Lịch sử đào tạo | Nhóm 1 | `training_record` |
| 31 | POST | `/api/v1/welders/{id}/training` | Thêm đào tạo | Nhóm 1 | `training_record` |
| 32 | GET | `/api/v1/attachments/{id}` | Metadata đính kèm (scan chứng chỉ) | Nhóm 1 | `attachment` |
| 33 | DELETE | `/api/v1/attachments/{id}` | Xoá đính kèm (version) | Nhóm 1 | `attachment` |
| 34 | GET | `/api/v1/projects/{code}/assignments` | Thợ trong dự án | Nhóm 1 | `assignment` |
| 35 | POST | `/api/v1/projects/{code}/assignments` | Đưa thợ vào dự án | Nhóm 1 | `assignment` |
| 36 | PATCH | `/api/v1/projects/{code}/assignments/{id}` | Sửa thông tin thợ trong dự án (version) | Nhóm 1 | `assignment` |
| 37 | DELETE | `/api/v1/projects/{code}/assignments/{id}` | Xoá assignment (version) | Nhóm 1 | `assignment` |
| 38 | GET | `/api/v1/projects/{code}/register-entries` | Chứng chỉ đã đăng ký trong dự án | Nhóm 1 | `register_entry` |
| 39 | POST | `/api/v1/projects/{code}/register-entries` | Đăng ký chứng chỉ vào dự án | Nhóm 1 | `register_entry` |
| 40 | PATCH | `/api/v1/projects/{code}/register-entries/{id}` | Sửa đăng ký (version) | Nhóm 1 | `register_entry` |
| 41 | DELETE | `/api/v1/projects/{code}/register-entries/{id}` | Xoá đăng ký (version) | Nhóm 1 | `register_entry` |
| 42 | POST | `/api/v1/projects/{code}/register-entries:import` | Nhập register hàng loạt (all-or-nothing) | Nhóm 1 | `register_entry` |
| 43 | POST | `/api/v1/projects/{code}/register:export` | Xuất register điền vào mẫu khách | Nhóm 1 | `export_log` |
| 44 | GET | `/api/v1/projects/{code}/items` | Danh sách món/mối hàn (lọc, phân trang) | Nhóm 2 | `item` |
| 45 | POST | `/api/v1/projects/{code}/items` | Tạo món | Nhóm 2 | `item` |
| 46 | GET | `/api/v1/items/{id}` | Chi tiết món + activities + welds + progress | Nhóm 2 | `item` |
| 47 | PATCH | `/api/v1/items/{id}` | Sửa món (version) | Nhóm 2 | `item` |
| 48 | DELETE | `/api/v1/items/{id}` | Xoá món (version, cascade) | Nhóm 2 | `item` |
| 49 | GET | `/api/v1/items/{id}/activities` | Hoạt động của món | Nhóm 2 | `item_activity` |
| 50 | POST | `/api/v1/items/{id}/activities` | Ghi hoạt động (append-only) | Nhóm 2 | `item_activity` |
| 51 | GET | `/api/v1/items/{id}/welds` | Danh sách mối hàn | Nhóm 2 | `weld_event` |
| 52 | POST | `/api/v1/items/{id}/welds` | Ghi mối hàn (append-only) | Nhóm 2 | `weld_event` |
| 53 | GET | `/api/v1/projects/{code}/items/progress` | Roll-up tiến độ theo món | Nhóm 2 | `item` |
| 54 | POST | `/api/v1/projects/{code}/items:import` | Nhập danh sách món hàng loạt | Nhóm 2 | `item` |
| 55 | GET | `/api/v1/projects/{code}/ndt-results` | Danh sách kết quả NDT | Nhóm 3 | `ndt_result` |
| 56 | GET | `/api/v1/ndt-results/{id}` | Chi tiết kết quả NDT | Nhóm 3 | `ndt_result` |
| 57 | POST | `/api/v1/projects/{code}/ndt-results` | Ghi kết quả NDT (append-only) | Nhóm 3 | `ndt_result` |
| 58 | POST | `/api/v1/projects/{code}/ndt-results:import` | Nhập NDT hàng loạt | Nhóm 3 | `ndt_result` |
| 59 | GET | `/api/v1/projects/{code}/quality-events` | Nhật ký sự kiện chất lượng | Nhóm 3 | `quality_event` |
| 60 | POST | `/api/v1/projects/{code}/quality-events` | Ghi sự kiện chất lượng (append-only) | Nhóm 3 | `quality_event` |
| 61 | GET | `/api/v1/projects/{code}/punch-items` | Danh sách khuyết điểm | Nhóm 3 | `punch_item` |
| 62 | POST | `/api/v1/projects/{code}/punch-items` | Tạo khuyết điểm | Nhóm 3 | `punch_item` |
| 63 | GET | `/api/v1/punch-items/{id}` | Chi tiết khuyết điểm | Nhóm 3 | `punch_item` |
| 64 | PATCH | `/api/v1/punch-items/{id}` | Sửa/đóng khuyết điểm (version) | Nhóm 3 | `punch_item` |
| 65 | DELETE | `/api/v1/punch-items/{id}` | Xoá khuyết điểm (version) | Nhóm 3 | `punch_item` |
| 66 | GET | `/api/v1/projects/{code}/drawings` | Danh sách bản vẽ (theo số + rev) | Nhóm 4 | `drawing` |
| 67 | GET | `/api/v1/drawings/{id}` | Chi tiết bản vẽ | Nhóm 4 | `drawing` |
| 68 | POST | `/api/v1/projects/{code}/drawings` | Thêm bản vẽ | Nhóm 4 | `drawing` |
| 69 | PATCH | `/api/v1/drawings/{id}` | Sửa bản vẽ (version) | Nhóm 4 | `drawing` |
| 70 | GET | `/api/v1/items/{id}/drawings` | Bản vẽ của món (kèm vai trò) | Nhóm 4 | `item_drawing` |
| 71 | POST | `/api/v1/items/{id}/drawings` | Gắn bản vẽ vào món | Nhóm 4 | `item_drawing` |
| 72 | DELETE | `/api/v1/items/{id}/drawings/{drawingId}` | Gỡ bản vẽ khỏi món (version) | Nhóm 4 | `item_drawing` |
| 73 | GET | `/api/v1/projects/{code}/weld-map-rows` | Weld Map sống | Nhóm 4 | `weld_map_row` |
| 74 | POST | `/api/v1/projects/{code}/weld-map-rows:import` | Nhập Weld Map (merge) | Nhóm 4 | `weld_map_row` |
| 75 | POST | `/api/v1/projects/{code}/weld-map:export` | Xuất Weld Map theo mẫu | Nhóm 4 | `weld_map_row` |
| 76 | GET | `/api/v1/projects/{code}/qac-batches` | Lịch sử file nguồn khách gửi | Nhóm 4 | `qac_import_batch` |
| 77 | GET | `/api/v1/qac-batches/{id}/rows` | Dòng nguồn của batch (kèm cột lạ) | Nhóm 4 | `qac_source_row` |
| 78 | GET | `/api/v1/projects/{code}/materials` | Danh sách vật tư / heat | Nhóm 5 | `material_item` |
| 79 | POST | `/api/v1/projects/{code}/materials` | Thêm vật tư (heat, MTC) | Nhóm 5 | `material_item` |
| 80 | GET | `/api/v1/materials/{id}` | Chi tiết vật tư | Nhóm 5 | `material_item` |
| 81 | PATCH | `/api/v1/materials/{id}` | Sửa vật tư (version) | Nhóm 5 | `material_item` |
| 82 | GET | `/api/v1/materials/{id}/allocations` | Món nào đã dùng heat này | Nhóm 5 | `material_allocation` |
| 83 | POST | `/api/v1/materials/{id}/allocations` | Cấp vật tư cho món | Nhóm 5 | `material_allocation` |
| 84 | DELETE | `/api/v1/materials/{id}/allocations/{itemId}` | Gỡ cấp vật tư (version) | Nhóm 5 | `material_allocation` |
| 85 | GET | `/api/v1/items/{id}/materials` | Vật tư của một món | Nhóm 5 | `material_allocation` |
| 86 | POST | `/api/v1/projects/{code}/materials:import` | Nhập danh sách vật tư | Nhóm 5 | `material_item` |
| 87 | GET | `/api/v1/projects/{code}/itp-documents` | Danh sách ITP | Nhóm 6 | `itp_document` |
| 88 | GET | `/api/v1/itp-documents/{id}` | Chi tiết ITP + các điểm kiểm tra | Nhóm 6 | `itp_document` |
| 89 | POST | `/api/v1/projects/{code}/itp-documents` | Tạo ITP | Nhóm 6 | `itp_document` |
| 90 | PATCH | `/api/v1/itp-documents/{id}` | Sửa ITP (version) | Nhóm 6 | `itp_document` |
| 91 | GET | `/api/v1/itp-documents/{id}/lines` | Điểm kiểm tra của ITP | Nhóm 6 | `itp_line` |
| 92 | POST | `/api/v1/itp-documents/{id}/lines` | Thêm điểm kiểm tra | Nhóm 6 | `itp_line` |
| 93 | PATCH | `/api/v1/itp-lines/{id}` | Sửa điểm kiểm tra (version) | Nhóm 6 | `itp_line` |
| 94 | DELETE | `/api/v1/itp-lines/{id}` | Xoá điểm kiểm tra (version) | Nhóm 6 | `itp_line` |
| 95 | GET | `/api/v1/projects/{code}/itp-signoffs` | Danh sách điểm kiểm tra đã đạt | Nhóm 6 | `itp_signoff` |
| 96 | GET | `/api/v1/itp-signoffs/{id}` | Chi tiết điểm kiểm tra đã đạt | Nhóm 6 | `itp_signoff` |
| 97 | POST | `/api/v1/projects/{code}/itp-signoffs` | Ký điểm kiểm tra | Nhóm 6 | `itp_signoff` |
| 98 | PATCH | `/api/v1/itp-signoffs/{id}` | Sửa ký (version) | Nhóm 6 | `itp_signoff` |
| 99 | GET | `/api/v1/projects/{code}/permits` | Danh sách permit | Nhóm 7 | `permit` |
| 100 | GET | `/api/v1/permits/{id}` | Chi tiết permit | Nhóm 7 | `permit` |
| 101 | POST | `/api/v1/projects/{code}/permits` | Mở permit | Nhóm 7 | `permit` |
| 102 | PATCH | `/api/v1/permits/{id}` | Sửa/đóng permit (version) | Nhóm 7 | `permit` |
| 103 | GET | `/api/v1/projects/{code}/toolbox-talks` | Danh sách họp an toàn đầu ca | Nhóm 7 | `toolbox_talk` |
| 104 | POST | `/api/v1/projects/{code}/toolbox-talks` | Ghi nhận họp an toàn | Nhóm 7 | `toolbox_talk` |
| 105 | GET | `/api/v1/projects/{code}/hse-events` | Danh sách sự cố / near-miss | Nhóm 7 | `hse_event` |
| 106 | GET | `/api/v1/hse-events/{id}` | Chi tiết sự kiện HSE | Nhóm 7 | `hse_event` |
| 107 | POST | `/api/v1/projects/{code}/hse-events` | Ghi sự kiện HSE | Nhóm 7 | `hse_event` |
| 108 | PATCH | `/api/v1/hse-events/{id}` | Cập nhật xử lý / đóng sự kiện (version) | Nhóm 7 | `hse_event` |
| 109 | GET | `/api/v1/projects/{code}/milestones` | Danh sách milestone — **chỉ đọc** | Nhóm 8 | `milestone` |
| 110 | GET | `/api/v1/milestones/{id}` | Chi tiết milestone — **chỉ đọc** | Nhóm 8 | `milestone` |
| 111 | GET | `/api/v1/projects/{code}/acceptance/summary` | Tổng hợp khối lượng nghiệm thu | Nhóm 8 | `item` + `milestone` |
| 112 | GET | `/api/v1/projects/{code}/acceptance/items` | Các món được tính khối lượng | Nhóm 8 | `item` |
| 113 | GET | `/api/v1/tasks` | Danh sách công việc (công ty) | Nhóm 9 | `task` |
| 114 | POST | `/api/v1/tasks` | Tạo công việc | Nhóm 9 | `task` |
| 115 | GET | `/api/v1/tasks/{id}` | Chi tiết công việc | Nhóm 9 | `task` |
| 116 | PATCH | `/api/v1/tasks/{id}` | Sửa công việc (version) | Nhóm 9 | `task` |
| 117 | DELETE | `/api/v1/tasks/{id}` | Xoá công việc (version) | Nhóm 9 | `task` |
| 118 | GET | `/api/v1/projects/{code}/export-logs` | Lịch sử xuất file | Nhóm 9 | `export_log` |
| 119 | GET | `/api/v1/projects/{code}/reports` | Danh sách loại báo cáo server dựng được | Nhóm 9 | cơ chế report |
| 120 | POST | `/api/v1/projects/{code}/reports/{reportKey}:generate` | Server dựng báo cáo → trả blob | Nhóm 9 | cơ chế report |
| 121 | POST | `/api/v1/blobs` | Upload file một lần (≤ 4 MB) | Đặc biệt | cơ chế blob |
| 122 | GET | `/api/v1/blobs/{sha256}` | Tải nội dung blob | Đặc biệt | cơ chế blob |
| 123 | HEAD | `/api/v1/blobs/{sha256}` | Kiểm tra blob tồn tại + metadata | Đặc biệt | cơ chế blob |
| 124 | POST | `/api/v1/blobs/uploads` | Mở phiên upload chunked | Đặc biệt | cơ chế blob |
| 125 | PATCH | `/api/v1/blobs/uploads/{uploadId}` | Gửi 1 chunk (4 MB) | Đặc biệt | cơ chế blob |
| 126 | POST | `/api/v1/blobs/uploads/{uploadId}:complete` | Chốt upload → trả sha256 | Đặc biết | cơ chế blob |
| 127 | DELETE | `/api/v1/blobs/uploads/{uploadId}` | Huỷ upload đang dở | Đặc biệt | cơ chế blob |
| 128 | GET | `/api/v1/alerts` | Cảnh báo đang mở (chứng chỉ, task, permit) | Đặc biệt | cơ chế alert |
| 129 | POST | `/api/v1/alerts/{alertKey}:acknowledge` | Đánh dấu đã xem cảnh báo | Đặc biệt | cơ chế alert |
| 130 | GET | `/api/v1/notifications` | Lịch sử thông báo đã gửi | Đặc biệt | `notification_history` |
| 131 | POST | `/api/v1/push-subscriptions` | Đăng ký Web Push của thiết bị | Đặc biệt | cơ chế push |
| 132 | DELETE | `/api/v1/push-subscriptions/{id}` | Huỷ đăng ký push | Đặc biệt | cơ chế push |

**Tổng: 132 endpoint** (trong đó **1** endpoint của nhóm 8 trả `405` cho mọi lệnh ghi:
`POST/PATCH/DELETE /api/v1/projects/{code}/milestones…` — xem §3.8).

---

## 7. Phụ lục quyết định

### 7.1 Các quyết định đã chọn (kèm lý do)

| # | Quyết định | Lý do |
|---|---|---|
| **D1** | `409` **chỉ** dành cho lệch `version`; trùng khóa và vi phạm luật ⇒ `422` với `code` khác | Client nhận 409 thì biết chắc phải `GET` lại rồi hỏi user; nếu 409 trộn lẫn nhiều nghĩa thì client phải đoán. Tách ra cũng khớp plan §3.2: *"Ràng buộc nghiệp vụ → lỗi rõ ràng, không phải conflict"* |
| **D2** | `version` nằm trong **body** của `PATCH`/`DELETE`, không phải query string | Body là nơi duy nhất mọi client (kể cả PWA offline) đã gửi được metadata của thao tác; query string dễ bị mất khi app tái tạo URL |
| **D3** | Body của 409 chứa **bản ghi server hiện tại đầy đủ** (`conflict.current`), không chỉ mã lỗi | Client vẽ lại form ngay mà không cần gọi thêm — quan trọng trên mạng yếu |
| **D4** | Danh sách trả `{items, total, page, pageSize}` **bọc trực tiếp**; đọc 1 dòng trả **đối tượng thẳng**; ghi trả **envelope `MutationResult`** | Bám đúng yêu cầu; và envelope ghi bám đúng `WMS.Application.Contracts.MutationResult<T>` để server/client nói chung một ngôn ngữ |
| **D5** | Tách **append-only** (sự kiện) và **version-checked** (dữ liệu chính); phân loại từng bảng ở §1.2 | Theo plan §3.2. Hệ quả: 409 chỉ có thể xảy ra ở dữ liệu chính — sự kiện **không bao giờ** xung đột, nên code hiện trường ghi NDT không cần xử lý 409 |
| **D6** | Hành động không phải CRUD dùng **hậu tố `:verb`** (`items:import`, `register:export`, `alerts/{key}:acknowledge`) | Giữ nguyên đường REST cho resource, vẫn cho phép hành động có tham số. Cùng ngôn ngữ với `plan-rebuild §3.2` đã dùng `items:import` |
| **D7** | `Idempotency-Key` là **UUID do client sinh**, lưu 24 giờ; server trả response cũ khi trùng key | Bắt buộc cho PWA gửi lại khi mất mạng (§5.1). UUID chứ không phải timestamp vì nhiều thiết bị có thể gửi cùng lúc |
| **D8** | Import là **all-or-nothing mặc định**, trả về **mọi** lỗi dòng, **không** ghi gì khi có lỗi | Giữ đúng hành vi cũ (một weld map 4 000 dòng lỗi dòng 2 000 không được để lại dự án nửa vời) và plan §3.2 |
| **D9** | `material_allocation` **thay** `material_issue` trong API; `material_item` là bảng gốc | `plan-platform-v2 §2.4` đã tách vật tư thành 2 bảng có vòng đời riêng. `material_issue` cũ là bảng tương đương cấp phối — xem §7.2 Q6 |
| **D10** | Blob **content-addressed** + upload **chunk 4 MB** có resume | Bắt buộc cho C2/C3 (plan §3.4). `sha256` làm khoá cache bất biến (§5.2) và tự dedupe |
| **D11** | Cảnh báo **do server gửi** (Web Push), `GET /alerts` chỉ là fallback poll | App cũ có timer cục bộ — không phù hợp server-first. "Không có timer cục bộ" là điểm khác biệt cần nêu rõ cho team |
| **D12** | Mẫu Excel nằm **trên server** (`register_template` JSONB trên `project`); server parse, server điền, browser chỉ tải về | Plan §3.3: "mẫu chuyển lên server, 1 bản/dự án"; Wave 3: "mẫu nằm trên server, export trả file về máy". Với 30 người dùng, 1 template/dự án tốt hơn 1 template/máy |
| **D13** | `milestone` **chỉ GET**; mọi lệnh ghi trả `405` | Plan §3.2: "Server-only, không mở API ghi cho client — số tiền không thể bị ghi từ máy cũ" |
| **D14** | Certificate `status` **tính lúc đọc** (server), client **không** được ghi | `CertRules.TryComputeStatus` đã định nghĩa thứ tự ưu tiên; ghi tay sẽ tạo 2 nguồn sự thật |
| **D15** | `POST /items/{id}/welds` **không chặn** khi chứng chỉ không hợp lệ tại ngày hàn — trả `warnings` | `ItemRules.WeldWarnings` + nguyên tắc "mối hàn đã xảy ra là sự thật, không thể bỏ". Chặn sẽ mất dữ liệu thực tế |
| **D16** | `GET /api/v1/blobs/{sha256}` có `Cache-Control: immutable`; cache client bị xoá khi server báo 404 hoặc khi logout | Không có endpoint xoá blob ⇒ file có thể bị dọn ngoài ý muốn; phải có đường gỡ cache |

### 7.2 Những chỗ **không chắc**, cần người khác xác nhận

| # | Câu hỏi | Vì sao quan trọng | Gợi ý mặc định đã dùng |
|---|---|---|---|
| **Q1** | `itp_signoff` là append-only (như plan §3.2 liệt kê) hay version-checked? Bảng có `UNIQUE(itp_line_id, item_id)` **và** `status` chuyển `Pending→Passed` — hai điều này không cùng lúc đúng | Quyết định có `PATCH /itp-signoffs/{id}` hay không, và có cần bỏ `UNIQUE` không | Đã chọn **version-checked** (§1.2). Cần xác nhận: nếu giữ append-only thì phải đổi `UNIQUE` thành partial unique theo `superseded_by IS NULL` |
| **Q2** | `hse_event` append-only hay version-checked? Cờ `closed` + `action` điền sau gợi ý có vòng đời | Quyết định có `PATCH /hse-events/{id}` | Đã chọn **version-checked** |
| **Q3** | `hse_event` có cần **trường bắt buộc theo NĐ 84** (pháp luật VN) hay chỉ checklist nội bộ? (plan Q5) | Quyết định shape của body `POST /hse-events` | Đã dùng **checklist nội bộ** theo plan Q5 |
| **Q4** | `milestone` cần **xuất hồ sơ quyết toán (BOQ)** ra file khách? (plan Q4) | Nếu có, cần thêm `reportKey = "boq"` vào `POST /reports/{reportKey}:generate` | Đã để **chưa** có; `reportKey` là chuỗi mở nên thêm sau không phá hợp đồng |
| **Q5** | Tiến độ tính theo **số mối hàn** hay **giá trị hợp đồng**? (plan Q3) | Quyết định ý nghĩa `GET /projects/{code}/progress` và `weightPct` | Đã tách: `progress` = số món; `acceptance/summary` = khối lượng × `weightPct` |
| **Q6** | `material_issue` (bảng cũ) có **bỏ hẳn** hay giữ làm bảng tương thích trong lúc ETL? | Quyết định có endpoint riêng cho `material_issue` không | Đã chọn: **API chỉ phục vụ `material_item` + `material_allocation`**; ETL gộp `material_issue` → `material_allocation` |
| **Q7** | Vật tư có cần **số lượng tồn kho** và cảnh báo thiếu? (plan Q6) | Nếu có, `material_item.qty` thành số tồn biến động ⇒ cần cơ chế trừ kho, khác hẳn "sổ cấp" | Đã chọn: **chỉ truy vết "đã dùng ở đâu"** theo plan Q6 |
| **Q8** | IdP nào: Keycloak của CNTT hay ASP.NET Core Identity + OpenIddict? (plan §3.5) | Quyết định endpoint `POST /auth/login` nhận code hay assertion, và claim `project_codes` lấy ở đâu | Đã viết theo OIDC chuẩn, **không** phụ thuộc IdP |
| **Q9** | Ngưỡng cảnh báo "sắp hết hạn" = 30 ngày — có cấu hình theo dự án không? | Ảnh hưởng `GET /alerts` | Đã dùng `CertRules.ExpiringSoonDays` = 30, **server** quyết định, client không hard-code |
| **Q10** | Import/xuất có cần mô hình **job bất đồng bộ** (`202` + polling) không? | Một weld map 40 000 dòng có thể vượt timeout của reverse proxy | Đã chọn **đồng bộ**; nếu cần thì thêm `GET /api/v1/jobs/{id}` — đây là **thay đổi hợp đồng**, cần duyệt |
| **Q11** | Có cần endpoint **`GET /api/v1/audit-logs`** cho Admin xem lịch sử thay đổi? | Đã có bảng `audit_log` nhưng chưa mở endpoint | **Chưa** mở (giữ nguyên "không mở endpoint ghi cho client"); có thể thêm sau bằng 1 endpoint GET, không phá hợp đồng |
| **Q12** | `register_template` / `weld_map_template` là **2 cột JSONB trên `project`** hay **1 bảng `project_template`**? | Quyết định shape của `GET/PUT /projects/{code}/register-template` | Đã chọn **2 cột JSONB** (khớp key `registerTemplate`/`weldMap` của `project.json` cũ) |
| **Q13** | Xoá mềm áp dụng cho **bảng nào**? | Quyết định `DELETE` trả 204 + xoá mềm hay xoá cứng, và có `deletedAt` trong response không | Đã chọn: **xoá mềm cho toàn bộ mô hình B** (plan §3.1), xoá cứng cho mô hình A vì chúng là log append-only |

### 7.3 Việc phải bổ sung vào schema (ngoài 40 bảng trong plan)

| Cần thêm | Vì sao | Gợi ý shape |
|---|---|---|
| `idempotency_record` | Không có bảng này thì `Idempotency-Key` không thể idempotent | `key` (PK, uuid), `user_id`, `method`, `path`, `request_hash`, `response_status`, `response_body`, `created_at`; index `(user_id, key)`; dọn sau 24 h |
| `app_user` (đã có ở hệ thống cũ, **cần mang sang**) | Nguồn sự thật cho `created_by/updated_by/deleted_by` và cho map Windows identity | thêm `windows_sid`/`upn`, `oidc_subject` |
| Cột `version` trên **mọi** bảng mô hình B | Cơ chế xung đột duy nhất | `version INTEGER NOT NULL DEFAULT 1` (plan §3.1 đã chốt) |
| `push_subscription` | `POST /push-subscriptions` cần chỗ lưu endpoint VAPID | `id`, `user_id`, `endpoint` (unique), `p256dh`, `auth`, `created_at`, `last_success_at` |
| `audit_log` (đã có, cần mở rộng) | Plan §3.1 yêu cầu ghi cả **ai** | thêm `actor_id`, `operation_id`, `project_id` |
| Cột `version` cho `itp_signoff` | Vì đã xếp vào mô hình B (§7.2 Q1) | |

---

*Đây là hợp đồng API cho **Wave 0**. Khi schema PostgreSQL và model `WMS.Domain` ổn định, mọi
thay đổi tên field hay endpoint trong tài liệu này phải được ghi lại ở §7.1 — hợp đồng chỉ
đổi được bằng quyết định có lý do, không bằng thói quen.*
