> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Hợp đồng API (REST) — WMS Wave 0

**Ngày:** 22/10/2026 (bản gốc) · **Cập nhật:** 25/11/2026 · **Trạng thái:** DRAFT — đang chờ review
**Nguồn:** `plan-rebuild-wms-platform-2026-10-22.md` §3.1–§3.5 · `architecture.md` §2, §11 ·
`plan-platform-v2-2026-09-29.md` §2.4 · `WMS.Domain` · `WMS.Application/Contracts`
**Phạm vi:** API của hệ thống WMS **mới** (multi-user, server-first, PostgreSQL). Client hiện tại là desktop; browser/PWA chỉ còn trong archive, không phải hướng phát triển.

> Tài liệu này là **hợp đồng giữa server và client**, không phải tài liệu kiểm thử. Mọi endpoint
> dưới đây đều truy vết được về một bảng trong 40 bảng (§1 của plan) hoặc về một cơ chế đã nêu
> ở §3.2/§3.4 của plan — cột **Nguồn** trong bảng tổng hợp (§6) cho biết endpoint đó phục vụ
> bảng nào. Endpoint nào không có bảng gốc thì đã được đánh dấu bằng cơ chế, không phải bằng bảng.

---

## 0. Nguyên tắc bất di bất dịch

| # | Nguyên tắc | Hệ quả cho client |
|---|---|---|
| P1 | **Server là nguồn sự thật duy nhất.** Không có replication, không tombstone, không `uid` toàn cục | Client không bao giờ tự quyết dữ liệu nào là "đúng". Change feed (§5.4) chỉ báo "có đổi" — nó không mang dữ liệu và không phải replication |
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
| **B — Version-checked** | Mọi verb ghi được mở cho bảng đó (`POST` / `PATCH` / `DELETE`) đều mang `version` của dòng client đang nhìn thấy. Lệch ⇒ `409`. Xoá là **xoá mềm** (`deleted_at`, `deleted_by`) trên bảng cần truy vết. | `welder`, `certificate`, `assignment`, `register_entry`, `welder_employment`, `availability_block`, `training_record`, `attachment`, `item`, `drawing`, `item_drawing`, `material_item`, `material_allocation`, `permit`, `toolbox_talk`, `hse_event`, `itp_document`, `itp_line`, `itp_signoff`, `task`, `project` | đầy đủ CRUD |

> **Hai ngoại lệ đã cân nhắc, ghi lại ở §7.2 để người khác xác nhận:**
> `hse_event` (có cờ `closed` + `action` điền sau) và `itp_signoff` (bảng có
> `UNIQUE(itp_line_id, item_id)` + `status` thay đổi được `Pending→Passed`) **không thể vừa
> append-only vừa giữ ràng buộc hiện có**. Tài liệu này xếp chúng vào **mô hình B**.
>
> **QC evidence layer (25/11/2026)** dùng mô hình A với bảng con/fact:
> `qc_inspection`, `qc_inspection_result`, `qc_inspection_defect`, `qc_repair`,
> `qc_hold_event` — project-scoped, neo natural key weld map
> `(project_id, weld_map_drawing_no, joint_no)`, **không** dùng `weld_map_row.id`.
> Chỉ hai link `result_inspection_id` / `reexam_inspection_id` được phép chuyển
> `NULL → fact id` trong transaction ghi; mọi nội dung fact khác là immutable.
> Trạng thái QC là suy dẫn từ evidence, không lưu cột `Status` thủ công (xem §3.3b).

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

- **`409 conflict` chỉ dành cho xung đột `version`.** `409 idempotency_key_reuse` là lỗi
  sổ idempotency (§1.7), **không** mở luồng “Keep mine”. Không dùng 409 cho trùng khóa hay vi phạm
  luật — xem §1.6. Client chỉ vào luồng merge khi `error.code == "conflict"`, không chỉ khi HTTP
  status là 409.
- **Ranh giới tổ chức (`org_id`)**: mọi dữ liệu company-scoped (welder, certificate, task,
  attachment, employment, availability, training, notification, audit) thuộc MỘT tổ chức.
  `SessionTokens` và `/api/v1/me` mang `orgId`; server chỉ trả/ghi các dòng của tổ chức trong
  phiên. Dòng của tổ chức khác được trả lời như không tồn tại (`404`), không bao giờ `403` —
  cùng nguyên tắc "không xác nhận sự tồn tại" như dự án ngoài phạm vi. Số CCCD và số chứng chỉ
  là duy nhất **theo tổ chức** (hai tổ chức được phép trùng số); `username` và `code` dự án
  vẫn duy nhất toàn hệ thống.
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
| `not_signed_in` | 401 | Request idempotency chưa đăng nhập, kể cả khi đã có response lưu của user khác | Không để key trở thành oracle đọc response |
| `forbidden` | 403 | Đã đăng nhập nhưng không có quyền / ngoài phạm vi dự án | Không tiết lộ sự tồn tại của dữ liệu ngoài phạm vi |
| `not_found` | 404 | Không có dòng, **hoặc** có nhưng user không có quyền đọc | Không phân biệt 2 trường hợp (chống dò) |
| `method_not_allowed` | 405 | Đúng path, sai method — **ví dụ `POST /milestones`** | Có `Allow` header |
| `conflict` | **409** | **Chỉ** lệch `version` | Có `error.conflict` (§1.3) |
| `idempotency_key_reuse` | 409 | Cùng `Idempotency-Key`, khác payload / khác scope / khác user, hoặc key đang được request khác xử lý | Không dùng cho xung đột `version`; xem §1.7 |
| `payload_too_large` | 413 | Vượt giới hạn (import > 50 000 dòng, blob > giới hạn) | |
| `unsupported_media_type` | 415 | `Content-Type` không đúng (vd. gửi JSON lên endpoint blob) | |
| `unique_violation` | 422 | Trùng khóa / partial unique index (vd. 2 chứng chỉ cùng `issuerCertNo`) | **Không phải 409** — xem §7.1 D1 |
| `rejected_by_rule` | 422 | Luật nghiệp vụ từ chối (vd. `item.kind` không nhận weld) | `message` nói rõ luật nào |
| `import_failed` | 422 | Import hàng loạt có dòng lỗi | Có `error.rowErrors` |
| `rate_limited` | 429 | Vượt quota | `Retry-After` |
| `internal_error` | 500 | Lỗi ngoài dự kiến | **Không** trả chi tiết nội bộ; mọi lỗi được ghi log server kèm `operationId` |
| `malformed_request` | 400 | Body thiếu, JSON hỏng hoặc không đúng shape endpoint yêu cầu | Không để lỗi parse của framework thành 500 |

> Server **không** trả stack trace, tên bảng, câu SQL hay đường dẫn file cho client.
>
> **QC (25/11/2026):** trùng `reportNo` trong cùng dự án hoặc tạo repair thứ hai cho cùng
> `qc_inspection_result` là `422 unique_violation` (field tương ứng là `reportNo` / `inspectionId`),
> không phải 500. Thiếu bằng chứng `Accept` hoặc ID trong body không khớp ID trên URL là
> `400 validation_failed`. Vi phạm chronology, once-guard result/repair/re-exam, method re-exam bắt
> buộc, defect/repair trên request chưa có result, hoặc release hai lần là `422 rejected_by_rule`.
> Release chính người đặt hold cũng trả `422 rejected_by_rule`; thiếu quyền thì `403 forbidden`.
> QC không có lỗi xung đột `version` (`409 conflict`).

### 1.7 Idempotency

Mọi request **có thay đổi dữ liệu** — `POST`, `PUT`, `PATCH`, `DELETE` — nhận header
**`Idempotency-Key`** (UUID v4, do client sinh). Bắt buộc cho: nhập hàng loạt, mọi thao tác
trong hàng chờ offline (§5.1), và mọi thao tác có thể gửi lại.

> **Quyết định 27/10/2026 — mở rộng từ POST sang mọi verb ghi.** Lý do cũ ("PATCH/DELETE
> đã mang `version`, version cũ bị từ chối nên không cần key") đúng cho retry đến **sau**
> khi lần đầu đã commit, và **sai** cho đúng trường hợp cơ chế này tồn tại để chống: response
> mất trên đường về, retry đến với `version` nay đã cũ ⇒ server trả `409`, và client không
> phân biệt được với xung đột thật. Desktop offline một giờ sẽ thấy "người khác vừa sửa" cho
> chính thao tác của mình.

Cơ chế server:

1. Key lưu vào bảng `idempotency_record` (key, org_id, user_id, scope = `"METHOD path"`, method, path,
   request_hash, response_status, response_body, created_at, expires_at).
2. Cùng key + **cùng** `scope` + **cùng** `request_hash` + cùng org + **cùng user** ⇒ trả lại
   **nguyên response cũ** với header `Idempotent-Replay: true`. Không ghi lần hai.
3. Cùng key + **khác** `scope`, **khác** `request_hash` hoặc **khác user** ⇒
   `409 idempotency_key_reuse`. Scope là một phần danh tính của key: hai endpoint nhận cùng
   một key — dù body giống nhau, điều thường xảy ra với hai PATCH — không phải là một lần retry.
   User binding không cho phép một tài khoản đọc response đã lưu của tài khoản khác.
4. Key sống 24 giờ rồi bị dọn (job nền mỗi giờ). `GET`/`HEAD`/`OPTIONS` **không** dùng key.
   Từ migration `0010`, mọi request đã đăng nhập ghi `user_id` của người claim key (backfill từ
   `created_by` cho bản ghi cũ); `NULL` chỉ dành cho endpoint ẩn danh như login/refresh. Index
   `(user_id, key)` phục vụ replay user-scope.
5. Client **giữ nguyên key** qua mọi lần thử của cùng một thao tác, và **giữ nguyên bytes của
   body** — hash so sánh là hash của body, nên một replay serialize lại khác đi sẽ bị coi là
   key bị lạm dụng.
6. Response từ chối không được replay: key bị bỏ claim để client sửa dữ liệu rồi gửi lại. Request
   trùng key đang chạy nhưng chưa có response cũng nhận `409 idempotency_key_reuse`; client thử
   lại đúng key sau khi request đầu kết thúc, không tạo key mới.

`Idempotency-Key` phải là **UUID**, không phải timestamp — vì hai thiết bị có thể gửi cùng lúc.

**Toàn bộ 7 endpoint ghi QC** (create request, record result, add defect, create repair, set hold,
release hold) dùng middleware này. Gửi lại đúng method/path/bytes và cùng user trả nguyên response
`201` cũ + `Idempotent-Replay: true`, không tạo thêm fact/audit; đổi user hoặc dùng key cho QC khác
là `409 idempotency_key_reuse`.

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

QC là ngoại lệ có chủ đích của câu trên: fact append-only chỉ có mốc tạo, không `version`, không
xoá mềm. Mỗi write QC ghi fact/link và `audit_log` trong MỘT transaction; rollback thì fact, link
và audit cùng mất. Các action là `Created` / `ReexamRequested` / `HoldSet` / `HoldReleased`.

Áp dụng cho mọi write có hiệu lực, không chỉ QC:

- `create`: `after_json` là bản ghi vừa tạo; `diff_json` nêu action và các field đã đặt.
- `update`: `before_json`/`after_json` là bản ghi trước/sau; `diff_json` chỉ chứa field thực sự đổi.
- `delete`: `before_json` là bản ghi trước khi xoá mềm; `after_json` phản ánh trạng thái đã xoá.
- `joint_stage_event` là sự kiện append-only; audit ghi nội dung event và actor, không sửa event cũ.
- Import ghi audit theo từng entity đã tạo/cập nhật (hoặc một operation entry kèm danh sách id
  chính xác), không ghi “thành công” khi không có dòng nào thay đổi.
- Audit và mutation phải commit/rollback cùng transaction. Không ghi audit sau khi mutation đã commit,
  và không ghi audit cho một request bị từ chối hoặc ảnh hưởng 0 dòng.
- Không bao giờ ghi mật khẩu, password hash, access/refresh token hoặc secret vào audit.
- Không có endpoint sửa/xoá audit. Việc sửa một quyết định sai được ghi như một thay đổi mới,
  không viết lại lịch sử.

### 1.10 Health check — `/healthz` và `/readyz` (ngoài `/api/v1`, đã triển khai)

Hai probe vận hành nằm **ngoài** `/api/v1` nên **không** tính vào bảng tổng hợp §6;
mọi client nghiệp vụ không dùng chúng làm dữ liệu (client đồng bộ chỉ dùng
`/readyz` làm ConnectivityMonitor — xem §5.4 và `desktop-sync-plan.md`):

```
GET /healthz   → 200                         process sống; KHÔNG hứa gì về database
GET /readyz    → 200 {"status":"ready"}      process sống VÀ PostgreSQL trả lời `SELECT 1`
               → 503                         database không tới được
```

- `/healthz` là liveness: .NET trả `{"status":"ok"}`, server Rust trả 200 với body
  rỗng — client chỉ được quyết định theo **status code**, không parse body của liveness.
- `/readyz` là readiness: 503 phải **không mang** connection string hay SQL error —
  probe có thể chạm được từ VPN; lời giải thích nằm ở log server, không nằm trong body.
  Cả hai server .NET và Rust đã cùng shape này (Rust parity 28/11/2026).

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
| `POST /api/v1/auth/login` | `{ username, password, deviceLabel? }` ⇒ token | Sai mật khẩu 5 lần ⇒ khoá 60 giây (`LoginPolicy`). Token trả về mang `orgId` của tài khoản |
| `POST /api/v1/auth/refresh` | `{ refreshToken }` ⇒ token mới | **Xoay vòng**: token cũ hết hiệu lực ngay. Phiên lệch tổ chức với tài khoản bị từ chối |
| `POST /api/v1/auth/logout` | kết thúc phiên của token | Không cần body |
| `GET /api/v1/me` | ai tôi là, được làm gì | Trả `orgId` cùng các quyền cấp công ty đang áp dụng để client render; quyền dự án nằm trong `projects[].permissions` |
| `GET /api/v1/users` | danh sách tài khoản | **Admin**, chỉ tài khoản cùng tổ chức |
| `POST /api/v1/users` | tạo tài khoản | **Admin** |
| `PATCH /api/v1/users/{id}` | sửa (tên, vai trò, khoá, dự án) | **Admin**; khoá ⇒ mọi phiên của tài khoản đó bị thu hồi |
| `POST /api/v1/users/{id}/password` | đổi mật khẩu | Của chính mình thì không cần Admin; đổi xong mọi phiên bị thu hồi |
| `GET /api/v1/users/{id}/sessions` | các phiên đang mở | Của chính mình thì không cần Admin |

**Last-active Admin:** không thể hạ vai trò hoặc vô hiệu hoá Admin đang hoạt động cuối cùng **trong
cùng tổ chức (`org_id`)**. API kiểm tra bằng `AppAccountRules.CanWeaken` và khóa toàn bộ hàng
Admin đang hoạt động của tổ chức đó trong transaction để hai request đồng thời không cùng hạ
Admin cuối cùng. Lỗi trả `422 rejected_by_rule`.

**Mật khẩu**: lưu bằng PBKDF2-HMAC-SHA256 600 000 vòng (`PasswordHasher`), **không bao giờ**
ghi bản rõ. Đổi mật khẩu ⇒ **thu hồi mọi phiên**: một mật khẩu đổi mà token cũ vẫn sống
không phải là đổi mật khẩu, mà là đổi tên.

**Tài khoản đầu tiên** không tự tạo được: tạo bằng tay, một lần, trên máy chủ
(`wms-manager setup --username <u>` — mật khẩu qua biến `WMS_MANAGER_PASSWORD`,
hoặc tạo trong UI lần chạy đầu).
Lý do: nếu tài khoản đầu tiên tự sinh, thì ai tới trước cũng chiếm được quyền quản trị.
> **Lịch sử:** bản này từng hướng dẫn `dotnet run --project src/WMS.Server --
> --create-admin`; lệnh đó không còn tồn tại (repo Rust-only từ 01/12/2026).

**Phát hiện dùng lại token**: nếu một refresh token **đã được xoay** mà xuất hiện trở lại,
đó là dấu hiệu token bị lấy trộm — mọi phiên của tài khoản đó bị thu hồi ngay
(`SessionRules.ShouldRevokeAllSessions`). Một phiên bị thu hồi vì **đăng xuất** thì không
dính — đó là client cũ, không phải trộm cắp.

### 2.3 Vai trò và phạm vi dự án

- Vai trò: **`Admin`** / **`Operator`** — đúng `WMS.Domain.Security.UserRole`.
- Quyền cấp công ty dùng **7 verb đóng** (`AccessRules`): `ManageUsers`, `ManagePeople`,
  `ManageTasks`, `ExportSensitive`, `RestoreBackup`, `DeleteProject`, `ClearData`.
  `Admin` có tất cả; `Operator` không có verb nào. `ManagePeople` bảo vệ ghi/import
  welder và certificate; `ManageTasks` bảo vệ ghi task; `ExportSensitive` bảo vệ export
  roster/certificate chứa dữ liệu cá nhân. Guard được gọi **trong service**, không chỉ ẩn nút.
- **Phạm vi theo dự án**: mọi endpoint project-scoped kiểm tra user có trong `project_codes`
  không. Ngoài phạm vi ⇒ `403 forbidden` (hoặc `404` nếu không được tiết lộ sự tồn tại).
- Endpoint đọc công ty (`GET /welders`, `/certificates`, `/tasks`) yêu cầu đăng nhập,
  không yêu cầu phạm vi dự án. Write/import/export theo bảng quyền ở trên.
- **Permission key dự kiến:** `weldmap.edit`, `wps.view`, `wps.edit`, `people.view`,
  `people.edit`, `task.view`, `task.edit`, `export.run` vẫn nằm trong catalogue để tương thích
  dữ liệu cũ, nhưng chưa có endpoint thực thi. `ProjectPermissions.Allowed` từ chối các key này;
  panel phải gắn nhãn “Dự kiến — chưa có endpoint thực thi”, không hứa quyền chỉ vì có checkbox.
- **QC theo dự án:** mọi endpoint `/api/v1/projects/{code}/qc` đi qua
  `ProjectsService.EnsureCanAccess` (thành viên dự án) rồi `EnsurePermission`. Quyền dùng đúng
  catalogue `ProjectPermissions`: `quality.view` cho list inspections, list defects, list holds và
  summary; `quality.edit` cho tạo request/result/defect/repair và set hold; `quality.approve` cho
  release hold. Admin toàn cục bỏ qua theo `ProjectPermissions.Allowed`, người ngoài dự án, viewer
  chỉ đọc hoặc editor không có `quality.approve` bị `403 forbidden` và không ghi fact/audit.

### 2.4 `GET /api/v1/me`

```json
{
  "userId": "u-102", "userName": "nva", "displayName": "Nguyễn Văn A", "email": "nva@company.vn",
  "role": "Admin", "orgId": "org-1",
  "projects": [ { "code": "P1234", "name": "Kết cấu nhà xưởng số 1", "role": "Operator" } ],
  "permissions": ["ManageUsers", "ManagePeople", "ManageTasks", "ExportSensitive",
    "RestoreBackup", "DeleteProject", "ClearData"],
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
`availability_block` `training_record` `attachment`

Đọc danh sách/chi tiết chỉ cần đăng nhập. Mọi write/import welder hoặc certificate yêu cầu
`ManagePeople`; mọi export roster/certificate yêu cầu `ExportSensitive` (§2.3).

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/welders` | `status=Active\|Inactive\|Blacklist`, `q=`, `page` | list `welder` | — |
| POST | `/api/v1/welders` | `{name, dob, idNumber, phone, status}` | `201` + welder | `unique_violation` khi trùng CCCD **cùng tổ chức** (`org_id, id_number` unique partial; hai tổ chức được phép trùng số, rỗng thì không chặn) |
| GET | `/api/v1/welders/{id}` | — | welder + `certificates[]` rút gọn | `not_found` — gồm cả thợ của tổ chức khác |
| PATCH | `/api/v1/welders/{id}` | `{version, …}` | welder | `conflict` |
| DELETE | `/api/v1/welders/{id}` | `{version}` | `204` | `conflict`; `rejected_by_rule` nếu còn `weld_event` tham chiếu |
| GET | `/api/v1/welders/{id}/certificates` | `status=`, `page` | list certificate | — |
| POST | `/api/v1/welders/{id}/certificates` | `{discipline, process, position, code, ranges, dateOfTest, validUntil, issuerCertNo, wqtRef, origin, …}` | `201` + certificate | `unique_violation` trùng `issuerCertNo` **cùng tổ chức** |
| GET | `/api/v1/certificates` | `status=Active\|Expiring Soon\|Expired\|Superseded`, `expiringBefore=`, `process=`, `position=`, `welderId=`, `q=` | list certificate | — |
| GET | `/api/v1/certificates/{id}` | — | certificate | — |
| PATCH | `/api/v1/certificates/{id}` | `{version, …}` | certificate | `conflict` |
| DELETE | `/api/v1/certificates/{id}` | `{version}` | `204` | `rejected_by_rule` nếu đã có `register_entry` |
| GET | `/api/v1/certificates/{id}/standing` | `?on=yyyy-MM-dd` | trạng thái chứng chỉ **tại một ngày** | — |
| GET | `/api/v1/welders/{id}/employment` | — | list `welder_employment` | — |
| POST | `/api/v1/welders/{id}/employment` | `{fromDate, toDate, type}` | `201` | — |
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

### 3.2b Nhóm 2b — Pipeline sản xuất theo mối hàn (bàn giao hai phe, 02/12/2026)

Bảng: `joint_stage_event` (mô hình A — append-only, không `version`, không bao giờ 409)

**Bảy bước:** `Cutting` · `Dimension` (hiển thị "Dim Before Welding") · `FitUp` ·
`Welding` · `Visual` · `NDT` · `DimensionAfterWelding` (hiển thị "Dim After Welding").
Mã lưu `Dimension` giữ nguyên vì dữ liệu và file Excel đang dùng nó; chỉ nhãn hiển thị đổi.
`DimensionAfterWelding` là giá trị mới.

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/joint-production` | `drawingNo=`, `jointNo=`, `stage=Cutting\|Dimension\|FitUp\|Welding\|Visual\|NDT\|DimensionAfterWelding\|New\|Done`, `q=`, `page` | list joint + `stages[]` (mới nhất theo bước) + `currentStage` + `allPassed` + `anyFailed` + `lastActivityDate` + `lastRecordedAt` | — |
| GET | `/api/v1/projects/{code}/joint-production/events` | `drawingNo=`, `jointNo=` | list sự kiện, cũ nhất trước | `not_found` nếu mối hàn không nằm trong weld map |
| POST | `/api/v1/projects/{code}/joint-production:record` | `{weldMapDrawingNo, jointNo, stage, status: Submitted\|Passed\|Failed, eventDate, welderId?, notes?}` | `201` + joint (trạng thái suy dẫn sau ghi) | `403` sai nửa quyền; `422 rejected_by_rule` sai lượt; `404` mối hàn lạ; `422 validation_failed` sai trường |
| POST | `/api/v1/projects/{code}/joint-production:submit-batch` | `{stage, joints:[{weldMapDrawingNo, jointNo}], eventDate?, notes?}` | `201` + `{submitted, skipped:[{weldMapDrawingNo, jointNo, reason}]}` | `403` thiếu `production.submit`; `422` khi `stage` là bước của QC |
| GET | `/api/v1/projects/{code}/joint-production:export` | `format=xlsx\|pdf\|docx`, `drawingNo=`, `jointNo=`, `stage=` | file báo cáo (7 cột bước) | `validation_failed` sai `format` |
| GET | `/api/v1/projects/{code}/weld-summary` | `drawingNo=`, `holder=construction\|qc`, `stage=`, `q=`, `page`, `pageSize` | sổ tổng hợp chỉ đọc: identity + 7 bước + holder + QC evidence roll-up | `403` thiếu `production.view` |
| GET | `/api/v1/projects/{code}/weld-summary:report` | `format=xlsx\|pdf\|docx`, `drawingNo=`, `holder=` | báo cáo Weld Summary tiếng Việt, MỌI dòng khớp | `422` sai `format` |
| GET | `/api/v1/projects/{code}/data-control` | `drawingNo=`, `q=`, `status=Completed\|Not Complete`, `page`, `pageSize` | sổ Data Control: 104 giá trị keyed theo `DATA_CONTROL_COLUMNS` | `403` thiếu `quality.view` |
| PATCH | `/api/v1/projects/{code}/data-control/rows` | `{drawingNo, jointNo, version, values}` | row sau khi sửa; **chỉ** metadata weld map + report document (`report_no/date/notes`) được ghi; request Fit-up/Visual và header NDT bị đóng băng; QC result append-only | `403` thiếu `weldmap.edit`/`quality.edit`; `409` version; `422` cột derived/evidence/frozen (`fieldErrors`) |
| GET | `/api/v1/projects/{code}/data-control:export` | `template=true` | workbook .xlsx 104 cột đúng header khách; ghi `export_log` | `quality.view` |
| POST | `/api/v1/projects/{code}/data-control:import` | multipart `file`, `dryRun=true` | metadata-only (weld map + report document), `rowErrors` theo dòng Excel; cột evidence/frozen bị từ chối | `weldmap.edit` + `quality.edit` |
| PATCH | `/api/v1/projects/{code}/data-control/rows:batch` | `{rows:[{drawingNo, jointNo, version, values}]}` | nhiều dòng / 1 transaction / 1 lần load; `409` version | `weldmap.edit` + `quality.edit` |
| POST | `/api/v1/projects/{code}/qc/amendments` | `{inspectionId, reason, …fields}` | `201` amendment `Prepared`; bản gốc không đổi | `quality.edit`; tự duyệt bị chặn |
| POST | `/api/v1/projects/{code}/qc/amendments/{tail}` | `{note}` | `201` amendment `Applied`; giá trị hiệu lực do `qc_data` suy dẫn | `quality.approve`; khác người đề xuất |
| GET | `/api/v1/projects/{code}/qc/amendments/list` | `inspectionId=` | lịch sử amend của joint | `quality.view` |
| POST | `/api/v1/projects/{code}/ndt-requests` | `{joints:[{weldMapDrawingNo,jointNo}], requestDate?, requestNo?, issuedTo?, notes?}` | `201` + request (header + dòng Pending) | `403` thiếu `quality.edit`; dòng không ở NDT vào `skipped` |
| GET | `/api/v1/projects/{code}/ndt-requests` | — | list request, mới nhất trước | `quality.view` |
| GET | `/api/v1/projects/{code}/ndt-requests/{id}` | — | request + lines | `404` |
| GET | `/api/v1/projects/{code}/ndt-requests/{id}/export` | — | workbook .xlsx đúng shape import QC để nhà thầu điền | `quality.view`; `404` |
| POST | `/api/v1/projects/{code}/ndt-requests/{id}/apply` | — | `200` + `{passed, failed, notReady}` | `422` khi báo cáo chưa đầy đủ; cần `quality.edit` + `production.judge` |

**Ghi chú:**

- Định danh là **natural key của weld map** (`weld_map_drawing_no` + `joint_no`, citext —
  trim + không phân biệt hoa thường, cùng luật `WeldMapIdentity`) — KHÔNG phải
  `weld_map_row.id`, vì sổ weld map nhập lại theo batch và mối hàn sống qua mọi lần import.
- **Bàn giao hai phe:** `Submitted` là fact của Construction ("bước này xong, QC kiểm tra");
  `Passed`/`Failed` là verdict của QC. `:record` chọn quyền theo `status`:
  `Submitted` ⇒ `production.submit`; `Passed`/`Failed` ⇒ `production.judge`. Một tài khoản
  chỉ giữ một nửa không làm được nửa kia (403), nên Construction và QC phải là hai role.
- **ACC mới chuyển bước.** `REJ` đưa mối hàn về `rework_target` (bước trước; riêng
  `Visual` giữ nguyên `Visual`); sau khi bước trước được làm/kiểm lại và `Passed`, mối hàn
  quay lại đúng bước bị REJ để làm/kiểm lại lần nữa rồi mới tiến. Bảng `rework_target` là
  CODE trong `wms-core`, không phải dữ liệu.
- **Bước hiện tại = bước đầu tiên chưa đạt**, nhưng một bước `Failed` sẽ đẩy "người giữ"
  về bước trước; toàn bộ suy dẫn nằm ở `wms_core::derive_flow`, không lưu trạng thái.
  `Welding` không có verdict riêng: `Submitted(Welding)` tự đưa sang `Visual` cho QC.
- `:record` chỉ nhận đúng bước đang là lượt của người gọi. Bước tương lai hoặc sai người
  giữ ⇒ `422 rejected_by_rule`. `eventDate` trống ⇒ server đóng dấu ngày hôm nay.
- `:submit-batch` là "Bắt đầu gia công" trên một lựa chọn: một transaction, một audit cho
  mỗi dòng đã ghi; dòng không đúng bước nằm trong `skipped` và không làm hỏng cả lô.
  Tối đa 500 dòng mỗi lần.
- `stage` của GET danh sách còn nhận hai giá trị xem nhanh: `New` (chưa ghi bước nào) và
  `Done` (đã đạt đủ 7 bước).
- Xét quyền: `production.view` cho mọi lệnh đọc + export; `production.submit` cho
  `Submitted`; `production.judge` cho `Passed`/`Failed`. `production.edit` là **reserved**
  (không còn trao quyền) — dữ liệu gán cũ vẫn nằm trong bảng nhưng vô hiệu.
- `:export` xuất **toàn bộ** mối hàn khớp bộ lọc (`pageSize=0` — chỉ dành cho export, §1.4)
  và ghi một dòng `export_log` (`discipline = 'JointProduction'`, `template` = format).
- Change feed: entity `joint_stage_event`, append-only (mốc `created_at`, không có `deleted`).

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

### 3.3b Nhóm 3b — QC theo mối hàn (vertical slice API/lifecycle, 25/11/2026)

**Phạm vi đã hoàn thiện:** API + lifecycle server, màn QC trong Dioxus Desktop Rust
(outbox/offline theo joint resource key), import/export Excel, job approval maker-checker,
qualification-range gate và báo cáo QC riêng (xlsx/pdf/docx). **NDT Report (03/12/2026):**
sổ 23 cột per-joint, dialog 6 method ghi append-only qua `POST /qc/inspections:record`;
queue/export/apply/import nằm trong drawer `NDT Requests`.

Bảng: `qc_inspection` `qc_inspection_result` `qc_inspection_defect` `qc_repair`
`qc_hold_event` — project-scoped, mô hình A/fact append-only, không `version`, không
`PATCH`/`DELETE`. Natural key là `project_id + weld_map_drawing_no + joint_no`; các cột này là
`citext`, không neo vào `weld_map_row.id`. Request mới có `result = "Pending"`; sau khi ghi result,
`qc_inspection.result_inspection_id` trỏ tới fact kết quả.

| Method | Path | Query / Body chính | Response | Quyền / lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/qc/inspections` | `drawingNo=`, `jointNo=`, `method=`, `result=`, `page`, `pageSize` | list `QcInspectionDto`, mới nhất trước | `quality.view` |
| POST | `/api/v1/projects/{code}/qc/inspections` | `CreateQcInspectionRequest` | `201` + inspection (`Pending`) | `quality.edit`; `reexamRepairId` bắt đầu re-exam bắt buộc |
| POST | `/api/v1/projects/{code}/qc/inspections/{id}:result` | `RecordQcResultRequest` | `201` + inspection kèm `resultInspectionId` | `quality.edit`; Accept cần report/standard/clause |
| POST | `/api/v1/projects/{code}/qc/inspections:record` | `RecordQcReportRequest` (`weldMapDrawingNo`, `jointNo`, `method`, `inspectionDate`, `reportNo`, `acceptanceStandard`, `acceptanceClause`, `result`, `inspector`, `notes`, `coveragePercent`, `defects[]`) | `201` + inspection kèm result; tái dùng attempt `Pending` cùng method nếu có, nếu không mở attempt mới; defect append vào result | `quality.edit`; cùng `reportNo` + cùng joint/method ⇒ replay (không tạo attempt thứ hai), khác joint/method ⇒ `422 unique_violation`; Accept cần report/standard/clause |
| GET | `/api/v1/projects/{code}/qc/inspections/{id}/defects` | — | **mảng thẳng** `QcDefectDto[]`, cũ nhất trước | `quality.view`; `{id}` là **inspection/request id**, không phải result id |
| POST | `/api/v1/projects/{code}/qc/inspections/{id}/defects` | `AddQcDefectRequest` | `201` + `QcDefectDto` | `quality.edit`; cho phép nhiều defect trên cùng result |
| POST | `/api/v1/projects/{code}/qc/inspections/{id}/repairs` | `CreateQcRepairRequest` | `201` + `QcRepairDto` | `quality.edit`; chỉ từ result Reject/Repair/Rework |
| POST | `/api/v1/projects/{code}/qc/holds` | `SetQcHoldRequest` | `201` + `QcHoldDto` (`action = "Set"`) | `quality.edit`; reason bắt buộc |
| POST | `/api/v1/projects/{code}/qc/holds/{id}:release` | `ReleaseQcHoldRequest` | `201` + release event (`action = "Release"`, trỏ `holdId`) | `quality.approve`; maker-checker |
| GET | `/api/v1/projects/{code}/qc/holds` | `drawingNo=`, `jointNo=`, `spoolCode=`, `page`, `pageSize` | list hold/release event, mới nhất trước | `quality.view` |
| GET | `/api/v1/projects/{code}/qc/orphan-joints` | `page`, `pageSize` | `QcPaged<OrphanJointDto>`: `{weldMapDrawingNo, jointNo, sources[], recordCount}` — hồ sơ QC không có dòng cha trong danh mục `joint` | `quality.view`; queue đọc-only, **không** tự tạo joint giả; trigger `0026` đã chặn orphan mới nên danh sách chỉ giảm |
| GET | `/api/v1/projects/{code}/qc/joints/{drawingNo}/{jointNo}/summary` | — | `JointQcSummaryDto` suy dẫn | `quality.view` |
| POST | `/api/v1/projects/{code}/qc/inspections:import` | multipart `file` = .xlsx (sheet `Inspections` + tùy chọn `Defects`) | `ImportReport` (`rowCount`, `created`, `updated`, `warnings`) | `quality.edit`; all-or-nothing, `422 import_failed` + `rowErrors` theo số dòng Excel |
| GET | `/api/v1/projects/{code}/qc/inspections:export` | `template=true` = 1 dòng ví dụ | workbook .xlsx đúng shape import | `quality.view`; ghi `export_log` khi `template=false` |
| GET | `/api/v1/projects/{code}/qc/report` | `format=xlsx\|pdf\|docx`, `fromDate`, `toDate`, `drawingNo`, `jointNo`, `method`, `result` | file báo cáo QC tiếng Việt | `quality.view`; mỗi dòng filter vào báo cáo, ghi `export_log` |
| POST | `/api/v1/projects/{code}/qc/repairs/{id}:qualification` | `CheckQcQualificationRequest` (`repairId` trùng `{id}`, ngày thao tác) | `QcQualificationDto` (`Eligible \| NotEligible \| NotJudged`) | `quality.view`; thiếu dữ liệu ⇒ `NotJudged`, không suy ra `Eligible` |
| POST | `/api/v1/projects/{code}/qc/jobs` | `CreateQcJobApprovalRequest` (joint/spool, snapshot) | `201` + `QcJobApprovalDto` (`Prepared`) | `quality.edit`; một job mở cho mỗi đối tượng |
| GET | `/api/v1/projects/{code}/qc/jobs/{id}` | — | job + snapshot evidence bất biến | `quality.view` |
| POST | `/api/v1/projects/{code}/qc/jobs/{id}:approve` | `ApproveQcJobRequest` (`note` tùy chọn) | `201` + job (`Approved`) | `quality.approve`; maker-checker + chỉ approve khi evidence đủ, không hold/open work |
| GET | `/api/v1/projects/{code}/qc/jobs/{id}:report` | `format=xlsx\|pdf\|docx` | báo cáo snapshot của job đã `Approved` | `quality.view`; job chưa approve ⇒ `422 rejected_by_rule` |

**Body và vocabulary:**

- `CreateQcInspectionRequest`: `weldMapDrawingNo`, `jointNo`, `method`, `requestDate` bắt buộc;
  `requestNo`, `inspector`, `coveragePercent` (0–100), `reexamRepairId`, `notes` tùy chọn.
- `RecordQcResultRequest`: `inspectionId`, `inspectionDate`, `result` bắt buộc; `reportNo`,
  `acceptanceStandard`, `acceptanceClause`, `inspector`, `notes` tùy chọn. `Accept` bắt buộc cả
  ba ô `reportNo`/`acceptanceStandard`/`acceptanceClause`. `inspectionId` phải trùng `{id}`.
- `AddQcDefectRequest`: `inspectionId`, `defectType`, `location` bắt buộc; `size`, `length` (không
  âm), `unit`, `notes` tùy chọn. `inspectionId` phải trùng `{id}` và là request **đã có result**.
- `RecordQcReportRequest`: `weldMapDrawingNo`, `jointNo`, `method`, `inspectionDate`, `result`
  bắt buộc; `requestDate`, `requestNo`, `reportNo`, `acceptanceStandard`, `acceptanceClause`,
  `inspector`, `notes`, `coveragePercent`, `defects[]` tùy chọn. `defects[]` dùng shape
  `{defectType, location, size?, length?, unit?, notes?}` (không có `inspectionId` vì result
  chưa tồn tại lúc gửi). Đây là đường ghi của dialog **NDT Report**; server tái dùng attempt
  `Pending` cùng `(joint, method)` nếu có, nếu không tạo request rồi ghi result. Defect được
  dedupe theo đủ `defectType/location/size/length/unit/notes` để retry không nhân đôi.
- `CreateQcRepairRequest`: `inspectionId`, `repairDate`, `requiredReexamMethod` bắt buộc;
  `welderId`, `wpsRevisionId`, `certificateId`, `notes` tùy chọn. `inspectionId` phải trùng `{id}`.
  Certificate nếu có phải thuộc welder đã chọn; WPS revision phải thuộc cùng dự án.
- `SetQcHoldRequest`: `targetType` + `reason` bắt buộc. `Spool` cần `spoolCode`; `Joint` cần
  `weldMapDrawingNo` + `jointNo`. `ReleaseQcHoldRequest`: `holdId` + `reason` tùy chọn;
  `holdId` phải trùng `{id}`.
- `method` và `requiredReexamMethod`: `FitUp | VT | RT | UT | MT | PT | PMI | PWHT`.
  `result`: `Pending | Accept | Reject | Repair | Rework`.
- `ApproveQcJobRequest`: `note` tùy chọn. Endpoint hiện **chỉ approve**; server tự suy dẫn
  quyết định từ evidence và trả `422 rejected_by_rule` khi chưa đủ điều kiện. Không có
  transition `Rejected` trong implementation hiện tại.

**Lifecycle và maker-checker:**

- Inspection attempt tối đa MỘT result; kết quả sai sửa = tạo attempt mới, không sửa fact cũ.
  Inspection/re-exam date không được trước request date; repair date không được trước inspection
  date; re-exam date không được trước repair date.
- Chỉ result `Reject | Repair | Rework` mở repair được. Mỗi result tối đa MỘT repair. Repair bắt
  buộc `requiredReexamMethod`; request re-exam phải trỏ đúng repair cùng mối hàn, đúng method,
  đúng chronology, và mỗi repair chỉ có MỘT request/kết quả re-exam. Result re-exam phải ghi
  `reexaminesRepairId` trỏ đúng repair đã gắn với request. Re-exam `Accept` mới đóng repair.
- Defect là nhiều fact riêng cho MỘT result, không gộp type/length vào chuỗi. Fact result, defect,
  repair và hold event là append-only; release là event mới trỏ tới hold Set, không sửa hold cũ.
- **Maker-checker:** người đã set hold không được release chính hold đó, dù có
  `quality.approve`. Một hold Set chỉ được release đúng một lần, trong cùng dự án; release bị
  vi phạm trả `422 rejected_by_rule`, còn thiếu quyền trả `403 forbidden`.
- Summary suy dẫn mỗi lần đọc, không ghi trạng thái pipeline thứ hai. `Complete` chỉ true khi có
  method bắt buộc (từ `UTLAMPercent`/`UTPercent`, `MTPercent`, `RTPercent`, `PTPercent` của bản
  weld map mới nhất), mọi method có Accept hợp lệ, không còn reject/repair/re-exam mở và không
  còn hold. `Pending` nghĩa là chưa có bằng chứng Accept, không phải đã đạt. Hold Spool áp dụng
  cho mọi joint cùng spool (spool lấy từ `extra_json.SpoolCode`, fallback `piece_mark_no`).
- Mọi write QC dùng `Idempotency-Key` UUID và user-scope (§1.7). Không có endpoint sửa/xoá fact
  và không có 409 conflict kiểu `version`.

**Import/export QC:**

- Sheet `Inspections` bắt buộc header `WeldMapDrawingNo`, `JointNo`, `Method`, `RequestDate`;
  sheet `Defects` tùy chọn nối defect vào result qua `ReportNo` (hoặc drawing/joint khi file chỉ có
  một result mang kết quả). Template có đúng một dòng ví dụ `WM-EXAMPLE/J-1` — dòng đó cố ý
  **không** có trong weld map, nên upload template nguyên bản phải bị `422` và không ghi gì; người
  dùng thay bằng joint thật rồi mới import.
- Toàn file hoặc không dòng nào: mọi lỗi shape, joint không tồn tại, attempt trùng
  `(joint, method, requestDate)` trong file hoặc đã có trên server, `reportNo` trùng đều dồn vào
  `error.rowErrors` với key = số dòng Excel (header = dòng 1) trước khi mở transaction ghi.
- Export register (`template=false`) viết đúng shape import để round-trip; template chỉ có header +
  một dòng ví dụ. Cột thập phân dùng dấu chấm.

**Qualification-range gate:**

- `POST .../repairs/{id}:qualification` là **chỉ đọc**, trả `Eligible`, `NotEligible` hoặc
  `NotJudged` tại ngày thao tác. Thiếu dữ liệu chứng chỉ/WPS/range ⇒ `NotJudged`; không bao giờ
  suy diễn thành `Eligible`.
- Khi tạo repair có `welderId`/`wpsRevisionId`/`certificateId`, server kiểm tra certificate thuộc
  welder, WPS revision thuộc dự án; đây là kiểm tra tham chiếu, không thay gate qualification.

**Job approval (maker-checker):**

- `Prepared` chụp snapshot evidence bất biến; `Approved`/`Rejected` là transition DUY NHẤT được
  phép trên bảng job. Approve chỉ thành công khi evidence đủ theo summary, không còn reject/repair
  mở và không còn hold; người prepare không được tự approve.
- Báo cáo job chỉ đọc snapshot đã approve — sửa evidence sau đó không làm đổi báo cáo đã phát
  hành.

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
| POST | `/api/v1/projects/{code}/weld-map-rows:import` | §4.1 | `200` + `WeldMapImportResult` | `import_failed` + `error.rowErrors` |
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

### 3.4b WPS register (mới, 06/12/2026)

Bảng: `wps_document` `wps_revision` `wps_file` (+ liên kết `joint.wps_revision_id`, `wps_no_raw`, `wps_needs_review` từ `0036`)

Một WPS là **đầu mục** (`wps_document`, mã WPS) với nhiều **revision** (`wps_revision`, mỗi bản là một tài liệu đầy đủ). Mỗi đầu mục có tối đa **một** bản `Approved`; duyệt bản mới tự chuyển bản cũ sang `Obsolete` trong cùng transaction. Bản `Approved` là **bất biến**: sửa bằng cách clone sang revision `Draft` mới.

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/wps` | `q=`, `status=`, `process=`, `discipline=`, `subcontractor=`, `page`, `pageSize` | `PagedResult<WpsListRow>` (một dòng/WPS) | - |
| GET | `/api/v1/projects/{code}/wps:export` | `template=true` | file .xlsx | - |
| POST | `/api/v1/projects/{code}/wps` | `{wpsNo, subcontractor}` | `201` + envelope + WPS | `unique_violation` (`wpsNo`) |
| POST | `/api/v1/projects/{code}/wps:import` | file .xlsx | `ImportReport` | `import_failed` + `rowErrors` |
| GET | `/api/v1/wps/{id}` | - | WPS + mọi revision + files | - |
| PATCH | `/api/v1/wps/{id}` | `{version, wpsNo?, subcontractor?}` | WPS | `conflict` |
| DELETE | `/api/v1/wps/{id}` | `{version}` | `204` | `rejected_by_rule` nếu còn bản Approved hoặc đang được dùng |
| POST | `/api/v1/wps/{id}/revisions` | `{cloneFromRevisionId?, ...fields}` | `201` + WPS | trùng Rev ⇒ 422 |
| PATCH | `/api/v1/wps/revisions/{id}` | `{version, ...fields}` | WPS | 422 nếu không phải `Draft` |
| DELETE | `/api/v1/wps/revisions/{id}` | `{version}` | `204` | 422 nếu `Approved` hoặc đang được dùng |
| POST | `/api/v1/wps/revisions/{id}:approve` | `{version}` | WPS (bản cũ → `Obsolete`) | `quality.approve` |
| POST | `/api/v1/wps/revisions/{id}:obsolete` | `{version}` | WPS | `quality.approve` |
| POST | `/api/v1/wps/revisions/{id}/files` | multipart + `kind=PrimaryPdf\|Supporting` | `201` + WPS | 422 nếu đã có PDF chính |
| DELETE | `/api/v1/wps/files/{id}` | - | `204` | - |
| GET | `/api/v1/wps/files/{id}/content` | - | bytes + `Content-Disposition` | 404 |
| GET | `/api/v1/wps/{id}/usage` | - | list joint dùng WPS (kèm trạng thái revision) | - |
| GET | `/api/v1/projects/{code}/wps-review` | - | nhóm `wpsNoRaw` chưa khớp WPS | - |
| POST | `/api/v1/projects/{code}/wps-review:resolve` | `{wpsNoRaw, revisionId}` | `{updated}` | 422 nếu revision không `Approved` |

**Ghi chú:**

- Quyền: đọc `wps.view`; tạo/sửa/xoá/import/liên kết `wps.edit`; duyệt/huỷ `quality.approve`.
- Danh sách hiển thị **một dòng cho mỗi WPS**: bản `Approved` nếu có, nếu không thì bản mới nhất.
- `process` được chuẩn hoá khi ghi: `GTAW / FCAW` → `GTAW/FCAW`.
- File: metadata trong `wps_file`, bytes content-addressed dưới `WMS_FILE_ROOT`; PDF chính **không bắt buộc** để duyệt.
- Import: **một dòng = một revision**; đầu mục tạo theo mã WPS; dòng ghi `Approved` bị từ chối (duyệt là hành động riêng).
- Review queue: joint có `wps_needs_review` gom theo `wps_no_raw`; chỉ gán được revision `Approved`.

### 3.5 Nhóm 5 — Vật tư & truy xết heat

Bảng: `material_item` `material_allocation` (thay cho `material_issue` cũ — §7.1 D9)

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/materials` | `heatNo=`, `grade=`, `q=` | list `material_item` | — |
| POST | `/api/v1/projects/{code}/materials` | `{heatNo, mtcNo, description, grade, spec, size, qty, unit, receivedDate, location, extra}` | `201` + material | `unique_violation` (unique `heat_no`) |
| GET | `/api/v1/materials/{id}` | — | material | — |
| PATCH | `/api/v1/materials/{id}` | `{version, …}` | material | `conflict` |
| GET | `/api/v1/materials/{id}/allocations` | `page` | list item đã dùng heat này | — |
| POST | `/api/v1/materials/{id}/allocations` | `{itemId, qty}` | `201` | `unique_violation` (`UNIQUE(material_id, item_id)`) |
| DELETE | `/api/v1/materials/{id}/allocations/{itemId}` | `{version}` | `204` | — |
| GET | `/api/v1/items/{id}/materials` | — | list vật tư của món | — |
| POST | `/api/v1/projects/{code}/materials:import` | file .xlsx, upsert theo `heat_no` | `200` + `ImportReport(rowCount, created, updated, warnings)` | `import_failed` + `error.rowErrors` |
| GET | `/api/v1/projects/{code}/materials:export` | `template=true` | file .xlsx đúng shape import | — |

**Ghi chú:** đây là câu trả lời cho *"còn mối nào dùng heat 4471-B"* — `GET
/api/v1/materials/{id}/allocations` trả về đúng danh sách mối hàn. `extra` là các cột tùy chỉnh
theo field set của dự án (JSON, đối chiếu `EntityFieldSetRules`). Cột `mtc_blob_sha256` tồn tại
trong DB nhưng CHƯA có API ghi — đính kèm file MTC là việc của tương lai, đừng code client theo nó.

**Write pilot trên server Rust (28/11/2026):** `POST /api/v1/projects/{code}/materials`,
`PATCH /api/v1/materials/{id}` và `DELETE /api/v1/materials/{id}` đã port sang
`wms-server` — **duy nhất ba lệnh này**, và chỉ mount khi `WMS_ENABLE_WRITES=true`
(mặc định flag thiếu/sai ⇒ server read-only, route vắng mặt khỏi router, POST khi
tắt trả `405` với `Allow: GET,HEAD`). Semantics khớp .NET: transaction + audit cùng
transaction (§1.9), version lệch ⇒ `409` kèm `conflict.current` (§1.3), trùng
`heat_no` ⇒ `422 unique_violation` (D1), caller không thuộc dự án ⇒ `403`,
project của org khác ⇒ `404`, idempotency scope method + path + body hash + user/org
(§1.7). Import/export và allocations **chưa port** — chỉ .NET phục vụ; phần còn lại
của contract (mọi endpoint khác) vẫn .NET là write owner duy nhất. Client không cần
đổi gì: path/envelope/status giống hệt, server nào trả lời cũng vậy.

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

Đọc task chỉ cần đăng nhập; mọi write task yêu cầu `ManageTasks` (§2.3).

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

### 3.10 Nhóm 10 — Dashboard dự án (chỉ đọc, đã triển khai 05/11/2026)

Bảng nguồn: `weld_map_row` + `joint_stage_event` (theo dự án) · `certificate` + `task` (toàn công ty)

| Method | Path | Query / Body chính | Response | Lỗi đặc thù |
|---|---|---|---|---|
| GET | `/api/v1/projects/{code}/dashboard` | — | `{projectCode, projectName, client, location, today, generatedAtUtc, pipeline:{…}, alerts:{…}}` | `not_found` dự án lạ; `forbidden` ngoài thành viên hoặc thiếu `production.view` |

**Ghi chú:**

- **Chỉ đọc, suy dẫn khi đọc.** Không có bảng tổng hợp: `pipeline` dựng từ chính read model
  của màn Production (`JointStageRules.Summary`), nên dashboard và màn pipeline không thể
  lệch nhau. `alerts` đọc thẳng từ sổ chứng chỉ/task (D21).
- `pipeline.totalJoints` = số mối hàn **phân biệt** trong weld map; `notStarted` = chưa có
  sự kiện nào; `inProgress` = phần còn lại; `done` = đã đạt đủ 6 bước; `unresolvedFailures`
  = còn ít nhất một bước có kết quả mới nhất là `Failed`.
- `pipeline.stalled` = mối hàn đã bắt đầu, chưa xong, **không** có lỗi chưa xử lý, và
  `lastActivityDate` cách `today` ≥ `JointStageRules.StalledAfterDays` (7 ngày). Mối chưa
  bắt đầu **không** bị tính là stalled — nó là `notStarted`.
- `pipeline.stages[]`: mỗi bước có `passed` (kết quả mới nhất `Passed`), `failed` (mới nhất
  `Failed`, tức lỗi chưa sửa) và `current` (đang đứng tại bước đó). `current` chỉ đếm mối
  **đã có ít nhất một sự kiện**; mối chưa bắt đầu không bị đếm trùng vào bước đầu.
- `pipeline.stalledJoints` / `pipeline.unresolvedFailureJoints`: tối đa **10** mỗi danh sách,
  cũ nhất trước. Hai danh sách là **partition**: một mối đang lỗi không xuất hiện thêm ở
  danh sách stalled. `daysIdle` tính từ ngày làm việc (`event_date`), không phải `created_at`.
- `alerts` là số liệu **toàn công ty**, KHÔNG phải của riêng dự án: `certificate` và `task`
  không có `project_id`. UI phải ghi rõ "Company-wide"; `expiringSoonDays` do server trả
  (`CertRules.ExpiringSoonDays` = 30), client không hard-code.
- Quyền: `production.view` cho cả endpoint (phần lớn nội dung là trạng thái xưởng). Admin
  bỏ qua như mọi endpoint dự án.
- Cache: `ApiClient.GetAsync` cache dashboard như mọi GET; mọi write project-scoped, mọi write
  `joint_stage_event`, và mọi write `certificate`/`task` phải invalidate prefix dashboard
  (`CacheKeys.InvalidateFor` / `InvalidateForEntity`).

---

## 4. Endpoint đặc biệt

### 4.1 Nhập hàng loạt (`…:import`) — all-or-nothing, file .xlsx

Cùng một hợp đồng cho 5 endpoint đang SỐNG:

| Endpoint | Phạm vi | Khóa upsert | Ghi của update |
|---|---|---|---|
| `POST /api/v1/projects/{code}/materials:import` | dự án | `(project, heat_no)` | CHỈ các cột file mang |
| `POST /api/v1/projects/{code}/drawings:import` | dự án | `(project, number, revision)` | CHỈ các cột file mang; `revision` bắt buộc |
| `POST /api/v1/projects/{code}/weld-map-rows:import` | dự án | không (append-only theo batch) | — |
| `POST /api/v1/projects/{code}/joint-stages:import` | dự án | không (append-only) | — |
| `POST /api/v1/certificates:import` | toàn công ty | `(welder, code)` | CHỈ các cột file mang; số issuer duy nhất toàn công ty |

**Request** — multipart/form-data, MỘT phần `file` (`.xlsx`/`.xlsm`), server tự parse
(ClosedXML); header khớp theo tên cột của export hoặc tên trường chuẩn, quét 20 dòng đầu
nên header không nhất thiết nằm ở dòng 1:

```http
POST /api/v1/projects/P1234/materials:import
Authorization: Bearer …
Idempotency-Key: 6f1b0c1e-1f2a-4a5b-9c3d-7e8f9a0b1c2d
Content-Type: multipart/form-data; boundary=…
Content-Disposition: form-data; name="file"; filename="bom.xlsx"
```

`Idempotency-Key` do client sinh cho MỌI lần import (ApiClient.PostFileAsync đi qua đường
gửi chung như mọi verb ghi): server giữ câu trả lời nên một retry 401 gửi lại ĐÚNG bytes
được replay thay vì xử lý hai lần.

**Response — thành công (200):**

```json
{
  "rowCount": 120, "created": 100, "updated": 20,
  "warnings": ["Columns the file does not carry keep their current values: MTC no, …"]
}
```

Riêng weld map trả `WeldMapImportResult`: `{ batchId, sourceName, rowCount, sheetName,
headerRow, warnings }` (bảng `qac_dataset` giữ nguyên vẹn nguồn file, SHA-256, sheet).

**Response — thất bại (422 `import_failed`), KHÔNG có dòng nào được ghi:**

```json
{
  "error": {
    "code": "import_failed",
    "message": "The file was refused: 2 problems on rows 3, 5. Nothing was written — fix the rows and import again.",
    "rowErrors": {
      "3": "'12,5' is not a number. Use a dot as the decimal separator.",
      "5": "Welder 'NGUYEN VAN A' is not in the roster. Check the spelling or add the welder first."
    }
  }
}
```

Quy tắc bắt buộc:

- **`rowErrors` là OBJECT** với khóa là **số dòng spreadsheet** (1-based, header là dòng 1),
  giá trị là thông điệp (có thể nhiều lỗi ghép bằng hai dấu cách). UI vẽ bảng lỗi trực tiếp
  từ object này — không phải mảng. Lỗi do parser và lỗi do service dùng CÙNG cách đánh số
  (parser đóng dấu `SourceRow` vào từng dòng), kể cả khi có dòng trống giữa header và dữ liệu.
- Server **validate toàn bộ** trước, thu thập **mọi** lỗi rồi mới quyết định ghi hay không.
  Không dừng ở lỗi đầu tiên.
- **All-or-nothing**: một transaction — có 1 dòng lỗi là 0 dòng được ghi (hành vi bắt buộc
  từ hệ thống cũ: weld map 4 000 dòng lỗi dòng 2 000 không được để lại dự án nửa vời).
- **Cập nhật theo cột file mang** (materials/drawings/certificates): parser báo danh sách
  cột header thực sự có; kho chỉ `DO UPDATE` đúng các cột đó, còn `extra_json` gộp theo
  khóa. File sửa một cột không được phép xoá trắng các cột nó không nhắc tới; cột file
  không mang **giữ nguyên giá trị cũ** (cảnh báo trong `warnings` nêu rõ).
- **joint-stages:import không có khóa upsert** — ledger append-only: một verdict trùng
  chính xác (mối hàn, bước, kết quả, ngày công việc) với sự kiện đã có bị từ chối nguyên
  file với dòng bị nêu — một file gửi lại (retry sau timeout, bấm import lần nữa) nếu
  không bị chặn sẽ nhân đôi hồ sơ chất lượng không có cách nào sửa bằng API.
- **Trùng mã trong chính file** ⇒ lỗi dòng, không phải lỗi 500 (heat trùng, bản vẽ trùng,
  (welder, code) trùng, số chứng chỉ issuer trùng). Số issuer trùng với chứng chỉ KHÁC đã
  có (khác `(welder, code)`) cũng là lỗi dòng có tên — pre-check qua `idx_cert_issuer`,
  không để unique index ném 500 giữa transaction.
- Import là **đồng bộ**, online-only (file bytes không xếp hàng qua outbox — desktop ghi
  chú khi offline). Giới hạn thực tế: khối lượng mục tiêu 200–1 000 dòng/lần; kho ghi theo
  chunk 200 dòng/statement trong MỘT transaction; 1 000 dòng đo được ~120 ms.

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

> **Trạng thái 27/10/2026 — đã triển khai cho DESKTOP.** Hàng chờ nằm trong
> `WMS.Web.UI/Services/Sync/SyncService.cs`, kho là `ISyncStore`; desktop hiện thực bằng
> **SQLite** (`%LOCALAPPDATA%\WMS\sync.db`), web đăng ký `NullSyncStore` (không lưu gì) và
> giữ nguyên hành vi online-only. Đặc tả dưới đây là hợp đồng CHUNG; phần IndexedDB cho PWA
> vẫn là việc của W3-02. Chi tiết triển khai: [`desktop-sync-plan.md`](./desktop-sync-plan.md).

App giữ hàng chờ trong kho cục bộ của host — **SQLite** trên desktop, **IndexedDB**
(`db: wms`, `store: outbox`) trên PWA. Khi mất mạng, thao tác ghi **không** bị ném đi mà được
xếp vào hàng chờ; khi có mạng, app gửi lại.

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
5. **Xử lý `409` khi replay:** chỉ `error.code == "conflict"` mới đưa mục hàng chờ vào
   trạng thái `Conflict`, kèm `error.conflict.current` để UI hiện “đã có người sửa” và cho user
   chọn *ghi đè* (đọc `current.version` rồi gửi lại) hoặc *bỏ qua*. **Không tự merge.**
   `idempotency_key_reuse` không có `conflict.current`: **không** mở “Keep mine”, không
   ghi `conflict_json` và không tự đổi `Idempotency-Key`. Client hiện tại xử lý khác nhau:
   desktop .NET giữ `Pending` với backoff ngắn (có thể là request đầu còn đang chạy), chuyển
   `failed` khi quá 50 lần; desktop Rust đánh dấu `failed` ngay. Cả hai đều chặn các entry
   sau trên cùng `resource_key` cho tới khi người dùng kiểm tra/reconcile với server.
6. **Retry:** lỗi mạng / timeout / 408 / 425 / 429 / 5xx ⇒ backoff **1s → 5s → 15s → 60s → 5 phút**
   (`SyncRules.NextAttemptDelay`), tối đa 50 lần rồi chuyển `failed` để người dùng xem.
   Lỗi 4xx khác (trừ `conflict`) ⇒ `failed`, **không** thử lại mù — cần người dùng sửa.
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

### 5.4 Change feed — "từ lúc tôi đọc, có gì đổi?" (đã triển khai 27/10/2026)

Client giữ bản chụp những màn đã xem (§5.1) nên phải biết bản chụp đó đã cũ. Hai endpoint
**chỉ đọc**, trả về **thông báo** chứ không trả dữ liệu:

```
GET /api/v1/changes?since=<ISO-8601 UTC>&cursor=<opaque>&limit=<1..2000>
GET /api/v1/projects/{code}/changes?since=<ISO-8601 UTC>&cursor=<opaque>&limit=<1..2000>
```

```jsonc
{
  "changes": [
    { "entity": "drawing", "id": 5, "projectCode": "P1234",
      "updatedAt": "2026-10-27T10:00:00Z", "deleted": false }
  ],
  "serverTime": "2026-10-27T10:00:05Z",
  "hasMore": false,
  "nextCursor": "djF8NjM4OT…"   // opaque; null/absent on an older server
}
```

**Quy tắc:**

1. **Không mang dữ liệu, chỉ mang danh tính.** Client nghe thấy "có đổi" thì **xoá bản chụp**
   và đọc lại bằng endpoint thường. Nhờ vậy mỗi tài nguyên vẫn chỉ có MỘT hình dạng trên dây,
   và MỘT nơi quyết định người này được thấy gì — chính endpoint đó.
2. **`deleted: true` cho hàng xoá mềm.** Đây là lý do client biết một dòng đã biến mất mà
   không cần bảng tombstone: mọi read đều lọc `deleted_at IS NULL`, nên nếu feed im lặng thì
   bản chụp sẽ giữ một dòng không còn tồn tại.
3. **`nextCursor` là cursor để lưu, KHÔNG phải `serverTime`, KHÔNG phải `updatedAt` lớn nhất.**
   Đây là **keyset** `(stamp, table, id)` mã hoá base64url, và nó chỉ có nghĩa "mọi hàng tới
   đúng hàng này đã gửi". `serverTime` KHÔNG dùng làm cursor cho một trang bị cắt: các bảng
   được đọc riêng với `LIMIT`, danh sách gộp bị cắt ở `limit`, nên clock nằm TRƯỚC những hàng
   mà nhát cắt đã bỏ — dùng nó là nhảy qua đuôi backlog vĩnh viễn. `updated_at` là `now()` lúc
   **bắt đầu** transaction; một transaction mở trước lần hỏi trước có thể commit sau nó, nên
   client lùi stamp **2 phút** (`SyncOptions.ChangeCursorOverlap`) **lúc GỬI**, không lưu giá
   trị đã lùi (lùi rồi lưu là mỗi lượt trôi ngược 2 phút).
4. **`hasMore: true`** nghĩa là trang bị cắt: hỏi tiếp bằng **`cursor: nextCursor`**, `since`
   giữ nguyên. Client lặp tới khi `hasMore: false` rồi mới ghi cursor đã lưu. Drain chạm trần
   `MaxFeedPages` khi vẫn `hasMore` ⇒ **giữ cursor cũ** (những entry đã xoá cache vẫn áp, nhưng
   không được tuyên bố đã đọc hết backlog).
5. **Thiếu `since` = "từ bây giờ"**, không phải "từ đầu": trả `changes: []` và `serverTime`,
   để lần hỏi đầu tiên của một máy mới không kéo cả lịch sử về.
6. **`cursor` không đúng định dạng ⇒ 400 `validation_failed`.** Đoán một biên giới lạ là bỏ
   sót hoặc lặp hàng mà client không thể biết cái nào.
7. **Quyền:** feed cấp công ty chỉ cần đăng nhập (giống mọi endpoint trên các bảng đó). Feed
   cấp dự án đi qua `EnsureCanAccess` **và** lọc theo `drawing.view` / `material.view` /
   `weldmap.view` / `production.view` / `quality.view`: entity người dùng không được xem thì
   **bỏ qua**, không 403 cả request.
8. **QC change feed:** năm entity `qc_inspection`, `qc_inspection_result`,
   `qc_inspection_defect`, `qc_repair`, `qc_hold_event` chỉ xuất hiện khi có `quality.view`.
   Fact result/defect/hold dùng `created_at`; `qc_inspection` và `qc_repair` dùng
   `GREATEST(updated_at, created_at)`. Migration `0016` thêm `updated_at` và trigger **chỉ** cho
   hai chuyển `NULL → fact id`: `qc_inspection.result_inspection_id` và
   `qc_repair.reexam_inspection_id`. Nội dung fact vẫn append-only; không có `updated_by` và mốc
   feed không cho phép sửa nội dung. Nhờ vậy gắn kết quả/re-exam không bị bỏ sót dù `created_at`
   không đổi. Migration `0018` sửa guard append-only so sánh cột nullable bằng `IS NOT DISTINCT
   FROM`: trước đó `NULL = NULL` là NULL nên request không có `requestNo`/`inspector`/
   `coveragePercent`/`notes` **không nhận được result** (API trả 500). Có test hồi quy
   `A_request_with_every_optional_field_null_can_still_receive_a_result`.
9. **`qc_job_approval`:** job approval không đổi `updated_at` (guard append-only của migration
   `0019` giữ mốc tạo). Vì vậy stamp feed là
   `GREATEST(COALESCE(approved_at, created_at), created_at)`, để thời điểm approve xuất hiện
   ngay cả khi cursor nằm giữa thời điểm prepare và approve.
10. Feed **không phải** replication. Nó không thay thế endpoint nào, không dựng lại được dữ
    liệu, và P1 (§0) vẫn nguyên: server là nguồn sự thật duy nhất.
11. **Server Rust parity (28/11/2026):** `wms-server` phục vụ cả hai endpoint với cùng
    wire shape và cùng luật scope — feed cấp công ty chỉ cần đăng nhập và có **org
    fence** (hàng của org khác không bao giờ xuất hiện, khớp filter `org_id` của .NET).
    Feed cấp dự án phải **lookup dự án theo `code + org_id + deleted_at IS NULL`
    trước** membership/permission: cross-org, thiếu hoặc đã xoá ⇒ **404**; cùng org
    nhưng không phải thành viên ⇒ **403**. Sau khi đã xác định được phạm vi dự án,
    **lọc per-entity** theo quyền view (entity không được xem bị bỏ qua, không 403 cả
    request). SQL của feed phải JOIN `project` và kiểm tra `p.org_id` — `project.code`
    duy nhất toàn hệ thống nên chỉ `WHERE code` có thể lộ id/timestamp của dự án
    thuộc tổ chức khác. Cursor là keyset `v1|ticks|tableOrder|id` mã hoá base64url với
    `ticks` là .NET `DateTime.Ticks` (100 ns từ 0001-01-01 UTC, KHÔNG phải Unix epoch) —
    hai server ghi vào cùng client store trong giai đoạn strangler, nên cursor do .NET
    phát phải đọc được bởi Rust và ngược lại; trang bị cắt đặt tên **hàng cuối cùng đã
    gửi**, trang đủ đặt tên clock. Client không phân biệt server nào trả lời feed.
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
| 23 | GET | `/api/v1/welders/{id}/employment` | Lịch sử việc làm | Nhóm 1 | `welder_employment` |
| 24 | POST | `/api/v1/welders/{id}/employment` | Thêm hợp đồng | Nhóm 1 | `welder_employment` |
| 25 | GET | `/api/v1/welders/{id}/availability` | Khoảng không sẵn sàng | Nhóm 1 | `availability_block` |
| 26 | POST | `/api/v1/welders/{id}/availability` | Thêm khoảng không sẵn sàng | Nhóm 1 | `availability_block` |
| 27 | GET | `/api/v1/welders/{id}/training` | Lịch sử đào tạo | Nhóm 1 | `training_record` |
| 28 | POST | `/api/v1/welders/{id}/training` | Thêm đào tạo | Nhóm 1 | `training_record` |
| 29 | GET | `/api/v1/attachments/{id}` | Metadata đính kèm (scan chứng chỉ) | Nhóm 1 | `attachment` |
| 30 | DELETE | `/api/v1/attachments/{id}` | Xoá đính kèm (version) | Nhóm 1 | `attachment` |
| 31 | GET | `/api/v1/projects/{code}/assignments` | Thợ trong dự án | Nhóm 1 | `assignment` |
| 32 | POST | `/api/v1/projects/{code}/assignments` | Đưa thợ vào dự án | Nhóm 1 | `assignment` |
| 33 | PATCH | `/api/v1/projects/{code}/assignments/{id}` | Sửa thông tin thợ trong dự án (version) | Nhóm 1 | `assignment` |
| 34 | DELETE | `/api/v1/projects/{code}/assignments/{id}` | Xoá assignment (version) | Nhóm 1 | `assignment` |
| 35 | GET | `/api/v1/projects/{code}/register-entries` | Chứng chỉ đã đăng ký trong dự án | Nhóm 1 | `register_entry` |
| 36 | POST | `/api/v1/projects/{code}/register-entries` | Đăng ký chứng chỉ vào dự án | Nhóm 1 | `register_entry` |
| 37 | PATCH | `/api/v1/projects/{code}/register-entries/{id}` | Sửa đăng ký (version) | Nhóm 1 | `register_entry` |
| 38 | DELETE | `/api/v1/projects/{code}/register-entries/{id}` | Xoá đăng ký (version) | Nhóm 1 | `register_entry` |
| 39 | POST | `/api/v1/projects/{code}/register-entries:import` | Nhập register hàng loạt (all-or-nothing) | Nhóm 1 | `register_entry` |
| 40 | POST | `/api/v1/projects/{code}/register:export` | Xuất register điền vào mẫu khách | Nhóm 1 | `export_log` |
| 41 | GET | `/api/v1/projects/{code}/items` | Danh sách món/mối hàn (lọc, phân trang) | Nhóm 2 | `item` |
| 42 | POST | `/api/v1/projects/{code}/items` | Tạo món | Nhóm 2 | `item` |
| 43 | GET | `/api/v1/items/{id}` | Chi tiết món + activities + welds + progress | Nhóm 2 | `item` |
| 44 | PATCH | `/api/v1/items/{id}` | Sửa món (version) | Nhóm 2 | `item` |
| 45 | DELETE | `/api/v1/items/{id}` | Xoá món (version, cascade) | Nhóm 2 | `item` |
| 46 | GET | `/api/v1/items/{id}/activities` | Hoạt động của món | Nhóm 2 | `item_activity` |
| 47 | POST | `/api/v1/items/{id}/activities` | Ghi hoạt động (append-only) | Nhóm 2 | `item_activity` |
| 48 | GET | `/api/v1/items/{id}/welds` | Danh sách mối hàn | Nhóm 2 | `weld_event` |
| 49 | POST | `/api/v1/items/{id}/welds` | Ghi mối hàn (append-only) | Nhóm 2 | `weld_event` |
| 50 | GET | `/api/v1/projects/{code}/items/progress` | Roll-up tiến độ theo món | Nhóm 2 | `item` |
| 51 | POST | `/api/v1/projects/{code}/items:import` | Nhập danh sách món hàng loạt | Nhóm 2 | `item` |
| 52 | GET | `/api/v1/projects/{code}/ndt-results` | Danh sách kết quả NDT | Nhóm 3 | `ndt_result` |
| 53 | GET | `/api/v1/ndt-results/{id}` | Chi tiết kết quả NDT | Nhóm 3 | `ndt_result` |
| 54 | POST | `/api/v1/projects/{code}/ndt-results` | Ghi kết quả NDT (append-only) | Nhóm 3 | `ndt_result` |
| 55 | POST | `/api/v1/projects/{code}/ndt-results:import` | Nhập NDT hàng loạt | Nhóm 3 | `ndt_result` |
| 56 | GET | `/api/v1/projects/{code}/quality-events` | Nhật ký sự kiện chất lượng | Nhóm 3 | `quality_event` |
| 57 | POST | `/api/v1/projects/{code}/quality-events` | Ghi sự kiện chất lượng (append-only) | Nhóm 3 | `quality_event` |
| 58 | GET | `/api/v1/projects/{code}/punch-items` | Danh sách khuyết điểm | Nhóm 3 | `punch_item` |
| 59 | POST | `/api/v1/projects/{code}/punch-items` | Tạo khuyết điểm | Nhóm 3 | `punch_item` |
| 60 | GET | `/api/v1/punch-items/{id}` | Chi tiết khuyết điểm | Nhóm 3 | `punch_item` |
| 61 | PATCH | `/api/v1/punch-items/{id}` | Sửa/đóng khuyết điểm (version) | Nhóm 3 | `punch_item` |
| 62 | DELETE | `/api/v1/punch-items/{id}` | Xoá khuyết điểm (version) | Nhóm 3 | `punch_item` |
| 63 | GET | `/api/v1/projects/{code}/drawings` | Danh sách bản vẽ (theo số + rev) | Nhóm 4 | `drawing` |
| 64 | GET | `/api/v1/drawings/{id}` | Chi tiết bản vẽ | Nhóm 4 | `drawing` |
| 65 | POST | `/api/v1/projects/{code}/drawings` | Thêm bản vẽ | Nhóm 4 | `drawing` |
| 66 | PATCH | `/api/v1/drawings/{id}` | Sửa bản vẽ (version) | Nhóm 4 | `drawing` |
| 67 | GET | `/api/v1/items/{id}/drawings` | Bản vẽ của món (kèm vai trò) | Nhóm 4 | `item_drawing` |
| 68 | POST | `/api/v1/items/{id}/drawings` | Gắn bản vẽ vào món | Nhóm 4 | `item_drawing` |
| 69 | DELETE | `/api/v1/items/{id}/drawings/{drawingId}` | Gỡ bản vẽ khỏi món (version) | Nhóm 4 | `item_drawing` |
| 70 | GET | `/api/v1/projects/{code}/weld-map-rows` | Weld Map sống | Nhóm 4 | `weld_map_row` |
| 71 | POST | `/api/v1/projects/{code}/weld-map-rows:import` | Nhập Weld Map (merge) | Nhóm 4 | `weld_map_row` |
| 72 | POST | `/api/v1/projects/{code}/weld-map:export` | Xuất Weld Map theo mẫu | Nhóm 4 | `weld_map_row` |
| 73 | GET | `/api/v1/projects/{code}/qac-batches` | Lịch sử file nguồn khách gửi | Nhóm 4 | `qac_import_batch` |
| 74 | GET | `/api/v1/qac-batches/{id}/rows` | Dòng nguồn của batch (kèm cột lạ) | Nhóm 4 | `qac_source_row` |
| 75 | GET | `/api/v1/projects/{code}/materials` | Danh sách vật tư / heat | Nhóm 5 | `material_item` |
| 76 | POST | `/api/v1/projects/{code}/materials` | Thêm vật tư (heat, MTC) | Nhóm 5 | `material_item` |
| 77 | GET | `/api/v1/materials/{id}` | Chi tiết vật tư | Nhóm 5 | `material_item` |
| 78 | PATCH | `/api/v1/materials/{id}` | Sửa vật tư (version) | Nhóm 5 | `material_item` |
| 79 | GET | `/api/v1/materials/{id}/allocations` | Món nào đã dùng heat này | Nhóm 5 | `material_allocation` |
| 80 | POST | `/api/v1/materials/{id}/allocations` | Cấp vật tư cho món | Nhóm 5 | `material_allocation` |
| 81 | DELETE | `/api/v1/materials/{id}/allocations/{itemId}` | Gỡ cấp vật tư (version) | Nhóm 5 | `material_allocation` |
| 82 | GET | `/api/v1/items/{id}/materials` | Vật tư của một món | Nhóm 5 | `material_allocation` |
| 83 | GET | `/api/v1/projects/{code}/itp-documents` | Danh sách ITP | Nhóm 6 | `itp_document` |
| 84 | GET | `/api/v1/itp-documents/{id}` | Chi tiết ITP + các điểm kiểm tra | Nhóm 6 | `itp_document` |
| 85 | POST | `/api/v1/projects/{code}/itp-documents` | Tạo ITP | Nhóm 6 | `itp_document` |
| 86 | PATCH | `/api/v1/itp-documents/{id}` | Sửa ITP (version) | Nhóm 6 | `itp_document` |
| 87 | GET | `/api/v1/itp-documents/{id}/lines` | Điểm kiểm tra của ITP | Nhóm 6 | `itp_line` |
| 88 | POST | `/api/v1/itp-documents/{id}/lines` | Thêm điểm kiểm tra | Nhóm 6 | `itp_line` |
| 89 | PATCH | `/api/v1/itp-lines/{id}` | Sửa điểm kiểm tra (version) | Nhóm 6 | `itp_line` |
| 90 | DELETE | `/api/v1/itp-lines/{id}` | Xoá điểm kiểm tra (version) | Nhóm 6 | `itp_line` |
| 91 | GET | `/api/v1/projects/{code}/itp-signoffs` | Danh sách điểm kiểm tra đã đạt | Nhóm 6 | `itp_signoff` |
| 92 | GET | `/api/v1/itp-signoffs/{id}` | Chi tiết điểm kiểm tra đã đạt | Nhóm 6 | `itp_signoff` |
| 93 | POST | `/api/v1/projects/{code}/itp-signoffs` | Ký điểm kiểm tra | Nhóm 6 | `itp_signoff` |
| 94 | PATCH | `/api/v1/itp-signoffs/{id}` | Sửa ký (version) | Nhóm 6 | `itp_signoff` |
| 95 | GET | `/api/v1/projects/{code}/permits` | Danh sách permit | Nhóm 7 | `permit` |
| 96 | GET | `/api/v1/permits/{id}` | Chi tiết permit | Nhóm 7 | `permit` |
| 97 | POST | `/api/v1/projects/{code}/permits` | Mở permit | Nhóm 7 | `permit` |
| 98 | PATCH | `/api/v1/permits/{id}` | Sửa/đóng permit (version) | Nhóm 7 | `permit` |
| 99 | GET | `/api/v1/projects/{code}/toolbox-talks` | Danh sách họp an toàn đầu ca | Nhóm 7 | `toolbox_talk` |
| 100 | POST | `/api/v1/projects/{code}/toolbox-talks` | Ghi nhận họp an toàn | Nhóm 7 | `toolbox_talk` |
| 101 | GET | `/api/v1/projects/{code}/hse-events` | Danh sách sự cố / near-miss | Nhóm 7 | `hse_event` |
| 102 | GET | `/api/v1/hse-events/{id}` | Chi tiết sự kiện HSE | Nhóm 7 | `hse_event` |
| 103 | POST | `/api/v1/projects/{code}/hse-events` | Ghi sự kiện HSE | Nhóm 7 | `hse_event` |
| 104 | PATCH | `/api/v1/hse-events/{id}` | Cập nhật xử lý / đóng sự kiện (version) | Nhóm 7 | `hse_event` |
| 105 | GET | `/api/v1/projects/{code}/milestones` | Danh sách milestone — **chỉ đọc** | Nhóm 8 | `milestone` |
| 106 | GET | `/api/v1/milestones/{id}` | Chi tiết milestone — **chỉ đọc** | Nhóm 8 | `milestone` |
| 107 | GET | `/api/v1/projects/{code}/acceptance/summary` | Tổng hợp khối lượng nghiệm thu | Nhóm 8 | `item` + `milestone` |
| 108 | GET | `/api/v1/projects/{code}/acceptance/items` | Các món được tính khối lượng | Nhóm 8 | `item` |
| 109 | GET | `/api/v1/tasks` | Danh sách công việc (công ty) | Nhóm 9 | `task` |
| 110 | POST | `/api/v1/tasks` | Tạo công việc | Nhóm 9 | `task` |
| 111 | GET | `/api/v1/tasks/{id}` | Chi tiết công việc | Nhóm 9 | `task` |
| 112 | PATCH | `/api/v1/tasks/{id}` | Sửa công việc (version) | Nhóm 9 | `task` |
| 113 | DELETE | `/api/v1/tasks/{id}` | Xoá công việc (version) | Nhóm 9 | `task` |
| 114 | GET | `/api/v1/projects/{code}/export-logs` | Lịch sử xuất file | Nhóm 9 | `export_log` |
| 115 | GET | `/api/v1/projects/{code}/reports` | Danh sách loại báo cáo server dựng được | Nhóm 9 | cơ chế report |
| 116 | POST | `/api/v1/projects/{code}/reports/{reportKey}:generate` | Server dựng báo cáo → trả blob | Nhóm 9 | cơ chế report |
| 117 | POST | `/api/v1/blobs` | Upload file một lần (≤ 4 MB) | Đặc biệt | cơ chế blob |
| 118 | GET | `/api/v1/blobs/{sha256}` | Tải nội dung blob | Đặc biệt | cơ chế blob |
| 119 | HEAD | `/api/v1/blobs/{sha256}` | Kiểm tra blob tồn tại + metadata | Đặc biệt | cơ chế blob |
| 120 | POST | `/api/v1/blobs/uploads` | Mở phiên upload chunked | Đặc biệt | cơ chế blob |
| 121 | PATCH | `/api/v1/blobs/uploads/{uploadId}` | Gửi 1 chunk (4 MB) | Đặc biệt | cơ chế blob |
| 122 | POST | `/api/v1/blobs/uploads/{uploadId}:complete` | Chốt upload → trả sha256 | Đặc biết | cơ chế blob |
| 123 | DELETE | `/api/v1/blobs/uploads/{uploadId}` | Huỷ upload đang dở | Đặc biệt | cơ chế blob |
| 124 | GET | `/api/v1/alerts` | Cảnh báo đang mở (chứng chỉ, task, permit) | Đặc biệt | cơ chế alert |
| 125 | POST | `/api/v1/alerts/{alertKey}:acknowledge` | Đánh dấu đã xem cảnh báo | Đặc biệt | cơ chế alert |
| 126 | GET | `/api/v1/notifications` | Lịch sử thông báo đã gửi | Đặc biệt | `notification_history` |
| 127 | POST | `/api/v1/push-subscriptions` | Đăng ký Web Push của thiết bị | Đặc biệt | cơ chế push |
| 128 | DELETE | `/api/v1/push-subscriptions/{id}` | Huỷ đăng ký push | Đặc biệt | cơ chế push |
| 129 | GET | `/api/v1/projects/{code}/joint-production` | Pipeline sản xuất của các mối hàn | Nhóm 2b | `joint_stage_event` |
| 130 | GET | `/api/v1/projects/{code}/joint-production/events` | Lịch sử sự kiện của một mối hàn | Nhóm 2b | `joint_stage_event` |
| 131 | POST | `/api/v1/projects/{code}/joint-production:record` | Ghi kết quả một bước (append-only) | Nhóm 2b | `joint_stage_event` |
| 132 | GET | `/api/v1/projects/{code}/joint-production:export` | Xuất báo cáo tiến độ (xlsx/pdf/docx) | Nhóm 2b | `joint_stage_event` + `export_log` |
| 133 | GET | `/api/v1/projects/{code}/dashboard` | Tổng quan dự án: tiến độ, mối kẹt, lỗi, cảnh báo toàn công ty | Nhóm 10 | `joint_stage_event` + `weld_map_row` + `certificate` + `task` |
| 134 | POST | `/api/v1/projects/{code}/materials:import` | UPSERT cả BOM từ .xlsx (khóa heat_no); cả file hoặc không dòng nào | Nhóm 5 | `material_item` |
| 135 | GET | `/api/v1/projects/{code}/materials:export` | BOM dạng .xlsx đúng shape import (`template=true` = 1 dòng ví dụ) | Nhóm 5 | `material_item` |
| 136 | POST | `/api/v1/projects/{code}/drawings:import` | UPSERT cả register từ .xlsx (khóa number+revision); file links sống sót | Nhóm 4 | `drawing` |
| 137 | GET | `/api/v1/projects/{code}/drawings:export` | Register dạng .xlsx đúng shape import | Nhóm 4 | `drawing` |
| 138 | POST | `/api/v1/certificates:import` | UPSERT cả sổ chứng chỉ từ .xlsx (khóa welder name + code) | Nhóm 1 | `certificate` |
| 139 | GET | `/api/v1/certificates:export` | Sổ chứng chỉ dạng .xlsx đúng shape import | Nhóm 1 | `certificate` |
| 140 | POST | `/api/v1/projects/{code}/joint-stages:import` | Append cả file bước sản xuất, gate tuần tự theo thứ tự dòng | Nhóm 2b | `joint_stage_event` |
| 141 | GET | `/api/v1/projects/{code}/joint-stages:export` | Sheet ghi bước: khóa điền sẵn, cột kết quả để trống | Nhóm 2b | `joint_stage_event` |
| 142 | DELETE | `/api/v1/materials/{id}` | Xoá vật tư — version trong body (§1.3) | Nhóm 5 | `material_item` |
| 143 | GET | `/api/v1/welders:export` | Sổ thợ dạng .xlsx (template=true = 1 dòng ví dụ) | Nhóm 1 | `welder` |
| 144 | GET | `/api/v1/projects/{code}/field-sets/{entity}` | Field set của entity (cột thường + tùy chỉnh) | Đặc biệt | `project.field_set_json` |
| 145 | PUT | `/api/v1/projects/{code}/field-sets/{entity}` | Đổi cột hiển thị (version) | Đặc biệt | `project.field_set_json` |
| 146 | GET | `/api/v1/projects/{code}/weld-map-settings` | Bản ánh cột file khách của weld map | Nhóm 4 | `project.weld_map_json` |
| 147 | PUT | `/api/v1/projects/{code}/weld-map-settings` | Đổi bản ánh xạ cột (version) | Nhóm 4 | `project.weld_map_json` |
| 148 | GET | `/api/v1/welders/{id}/readiness` | Thợ sẵn sàng làm việc vào ngày `on` — tính từ luật | Nhóm 1 | `welder` + `certificate` |
| 149 | GET | `/api/v1/welders/{id}/availability/blocks` | Các khoảng khả dụng/ngoài khả dụng | Nhóm 1 | `availability_block` |
| 150 | POST | `/api/v1/tasks/{id}:done` | Đánh dấu xong / mở lại (version trong body) | Nhóm 9 | `task` |
| 151 | POST | `/api/v1/tasks/{id}:folder` | Chuyển hồ sơ/đích lưu (version trong body) | Nhóm 9 | `task` |
| 152 | POST | `/api/v1/notifications/{id}:reschedule` | Dời lần nhắc tiếp theo | Đặc biệt | `notification_history` |
| 153 | GET | `/api/v1/audit` | Sổ kiểm tra: lọc entity/entityId/action/operationId | Đặc biệt | `audit_trail` |
| 154 | GET | `/api/v1/audit/{id}` | Chi tiết một bản ghi audit | Đặc biệt | `audit_trail` |
| 155 | GET | `/api/v1/changes` | Feed thay đổi toàn công ty (§5.4; chỉ cần đăng nhập) | Đặc biệt | `change_feed` |
| 156 | GET | `/api/v1/projects/{code}/changes` | Feed thay đổi trong một dự án (§5.4; `EnsureCanAccess`) | Đặc biệt | `change_feed` |
| 157 | GET | `/api/v1/users` | Danh sách tài khoản app | Auth | `app_user` |
| 158 | POST | `/api/v1/users` | Tạo tài khoản app | Auth | `app_user` |
| 159 | GET | `/api/v1/users/{id}` | Chi tiết một tài khoản app | Auth | `app_user` |
| 160 | PATCH | `/api/v1/users/{id}` | Sửa tài khoản (tên, vai trò, khoá, dự án); khoá ⇒ thu hồi mọi phiên | Auth | `app_user` |
| 161 | POST | `/api/v1/users/{id}/password` | Đặt lại mật khẩu (thu hồi mọi phiên) | Auth | `app_user` |
| 162 | GET | `/api/v1/users/{id}/sessions` | Các phiên đang mở của tài khoản | Auth | `auth_session` |
| 163 | POST | `/api/v1/projects` | Tạo dự án | Auth | `project` |
| 164 | GET | `/api/v1/attachments` | Danh sách đính kèm | Nhóm 1 | `attachment` |
| 165 | POST | `/api/v1/attachments` | Gắn đính kèm mới | Nhóm 1 | `attachment` |
| 166 | PATCH | `/api/v1/attachments/{id}` | Sửa metadata đính kèm (version) | Nhóm 1 | `attachment` |
| 167 | GET | `/api/v1/notifications/{id}` | Chi tiết một thông báo đã gửi | Đặc biệt | `notification_history` |
| 168 | POST | `/api/v1/notifications/{id}:acknowledge` | Đánh dấu đã đọc | Đặc biệt | `notification_history` |
| 169 | PATCH | `/api/v1/welders/{id}/employment/{periodId}` | Sửa giai đoạn việc làm (version) | Nhóm 1 | `welder_employment` |
| 170 | DELETE | `/api/v1/welders/{id}/employment/{periodId}` | Xoá giai đoạn việc làm (version) | Nhóm 1 | `welder_employment` |
| 171 | PATCH | `/api/v1/welders/{id}/availability/{blockId}` | Sửa khoảng bận (version) | Nhóm 1 | `availability_block` |
| 172 | DELETE | `/api/v1/welders/{id}/availability/{blockId}` | Xoá khoảng bận (version) | Nhóm 1 | `availability_block` |
| 173 | PATCH | `/api/v1/welders/{id}/training/{trainingId}` | Sửa khoá đào tạo (version) | Nhóm 1 | `training_record` |
| 174 | DELETE | `/api/v1/welders/{id}/training/{trainingId}` | Xoá khoá đào tạo (version) | Nhóm 1 | `training_record` |
| 175 | GET | `/api/v1/projects/{code}/qc/inspections` | List QC inspection request/result theo mối hàn (`quality.view`) | Nhóm 3b | `qc_inspection` + `qc_inspection_result` |
| 176 | POST | `/api/v1/projects/{code}/qc/inspections` | Tạo inspection attempt hoặc request re-exam (`quality.edit`) | Nhóm 3b | `qc_inspection` |
| 177 | POST | `/api/v1/projects/{code}/qc/inspections/{id}:result` | Append MỘT result cho request (`quality.edit`) | Nhóm 3b | `qc_inspection_result` + link `qc_inspection` |
| 178 | GET | `/api/v1/projects/{code}/qc/inspections/{id}/defects` | List defect của inspection (`quality.view`) | Nhóm 3b | `qc_inspection_defect` |
| 179 | POST | `/api/v1/projects/{code}/qc/inspections/{id}/defects` | Append defect cho result (`quality.edit`) | Nhóm 3b | `qc_inspection_defect` |
| 180 | POST | `/api/v1/projects/{code}/qc/inspections/{id}/repairs` | Tạo repair/rework + method re-exam bắt buộc (`quality.edit`) | Nhóm 3b | `qc_repair` |
| 181 | POST | `/api/v1/projects/{code}/qc/holds` | Append hold cho joint/spool (`quality.edit`) | Nhóm 3b | `qc_hold_event` |
| 182 | POST | `/api/v1/projects/{code}/qc/holds/{id}:release` | Append release, maker-checker (`quality.approve`) | Nhóm 3b | `qc_hold_event` |
| 183 | GET | `/api/v1/projects/{code}/qc/holds` | List hold/release event (`quality.view`) | Nhóm 3b | `qc_hold_event` |
| 184 | GET | `/api/v1/projects/{code}/qc/joints/{drawingNo}/{jointNo}/summary` | Suy dẫn hoàn tất QC, reject/repair mở, hold (`quality.view`) | Nhóm 3b | `qc_*` + `weld_map_row` |
| 185 | POST | `/api/v1/projects/{code}/qc/inspections:import` | Import .xlsx Inspections/Defects, all-or-nothing, `rowErrors` theo dòng (`quality.edit`) | Nhóm 3b | `qc_inspection` + `qc_inspection_result` + `qc_inspection_defect` |
| 186 | GET | `/api/v1/projects/{code}/qc/inspections:export` | Xuất register/template đúng shape import (`quality.view`) | Nhóm 3b | `qc_inspection` + `export_log` |
| 187 | GET | `/api/v1/projects/{code}/qc/report` | Báo cáo QC riêng xlsx/pdf/docx (`quality.view`) | Nhóm 3b | `qc_*` + `export_log` |
| 188 | POST | `/api/v1/projects/{code}/qc/repairs/{id}:qualification` | Gate qualification-range tại ngày thao tác, thiếu dữ liệu ⇒ `NotJudged` (`quality.view`) | Nhóm 3b | `qc_repair` + certificate/WPS |
| 189 | POST | `/api/v1/projects/{code}/qc/jobs` | Chuẩn bị QC job approval + snapshot evidence (`quality.edit`) | Nhóm 3b | `qc_job_approval` |
| 190 | GET | `/api/v1/projects/{code}/qc/jobs/{id}` | Đọc job approval và snapshot bất biến (`quality.view`) | Nhóm 3b | `qc_job_approval` |
| 191 | POST | `/api/v1/projects/{code}/qc/jobs/{id}:approve` | Approve/reject job, maker-checker (`quality.approve`) | Nhóm 3b | `qc_job_approval` |
| 192 | GET | `/api/v1/projects/{code}/qc/jobs/{id}:report` | Báo cáo snapshot của job đã approve (`quality.view`) | Nhóm 3b | `qc_job_approval` + `export_log` |
| 193 | POST | `/api/v1/projects/{code}/joint-production:submit-batch` | Gửi bước cho một lô mối hàn (`production.submit`) | Nhóm 2b | `joint_stage_event` |
| 194 | GET | `/api/v1/projects/{code}/weld-summary` | Sổ tổng hợp chỉ đọc (identity + pipeline + QC) | Nhóm 2b | `joint_stage_event` + `qc_inspection` + `qc_hold_event` |
| 195 | GET | `/api/v1/projects/{code}/weld-summary:report` | Báo cáo Weld Summary xlsx/pdf/docx | Nhóm 2b | `joint_stage_event` + `qc_inspection` |
| 196 | POST | `/api/v1/projects/{code}/ndt-requests` | Tạo Request NDT từ các mối hàn ở hàng chờ | Nhóm 3b | `qc_ndt_request` + `qc_inspection` |
| 197 | GET | `/api/v1/projects/{code}/ndt-requests` | Danh sách Request NDT | Nhóm 3b | `qc_ndt_request` |
| 198 | GET | `/api/v1/projects/{code}/ndt-requests/{id}` | Chi tiết Request + dòng | Nhóm 3b | `qc_ndt_request` |
| 199 | GET | `/api/v1/projects/{code}/ndt-requests/{id}/export` | Xuất workbook cho nhà thầu điền | Nhóm 3b | `qc_inspection` |
| 200 | POST | `/api/v1/projects/{code}/ndt-requests/{id}/apply` | Ghi verdict NDT vào pipeline | Nhóm 3b | `joint_stage_event` |
| 201 | GET | `/api/v1/projects/{code}/data-control` | Sổ QC Data Control 104 cột (read-only) | Nhóm 3b | `weld_map_row` + `qc_*` + `report_document` |
| 202 | PATCH | `/api/v1/projects/{code}/data-control/rows` | Sửa metadata weld map + report document; **không** ghi `qc_inspection`/`qc_ndt_request` | Nhóm 3b | `weld_map_row` + `report_document` |
| 203 | GET | `/api/v1/projects/{code}/qc-grid/{kind}` | Sổ workbook QC: `fit-up` (21), `visual` (31), `ndt` (23), `weld-summary` (36) cột; chỉ đọc | Nhóm 3b | `weld_map_row` + `qc_*` + `report_document` |
| 204 | POST | `/api/v1/projects/{code}/qc/inspections:record` | Ghi báo cáo NDT cho một joint: tái dùng/mở attempt, result + defects | Nhóm 3b | `qc_inspection` + `qc_inspection_result` + `qc_inspection_defect` |
| 205 | GET | `/api/v1/projects/{code}/data-control:export` | Xuất workbook 104 cột (template/register) | Nhóm 3b | `weld_map_row` + `qc_*` + `report_document` |
| 206 | POST | `/api/v1/projects/{code}/data-control:import` | Nhập metadata 104 cột, all-or-nothing, dry-run | Nhóm 3b | `weld_map_row` + `report_document` + `qc_import_batch` |
| 207 | PATCH | `/api/v1/projects/{code}/data-control/rows:batch` | Sửa nhiều dòng / 1 transaction | Nhóm 3b | `weld_map_row` + `report_document` |
| 208 | POST | `/api/v1/projects/{code}/qc/amendments` | Đề xuất sửa kết quả QC (Prepared) | Nhóm 3b | `qc_inspection_result_amendment` |
| 209 | POST | `/api/v1/projects/{code}/qc/amendments/{tail}` | Duyệt amend, maker-checker | Nhóm 3b | `qc_inspection_result_amendment` + `qc_report_number` |
| 210 | GET | `/api/v1/projects/{code}/qc/amendments/list` | Lịch sử amend | Nhóm 3b | `qc_inspection_result_amendment` |
| 211 | GET | `/api/v1/projects/{code}/qc/orphan-joints` | Queue joint mồ côi (QC evidence thiếu dòng cha) | Nhóm 3b | `joint` + sáu bảng QC |

**WPS register (mới, ngoài hợp đồng .NET):**

| W# | Method | Path | Việc | Nhóm | Bảng |
|---|---|---|---|---|---|
| W1 | GET | `/api/v1/projects/{code}/wps` | Danh sách WPS (một dòng/WPS) | WPS | `wps_document` + `wps_revision` + `wps_file` |
| W2 | GET | `/api/v1/projects/{code}/wps:export` | Xuất register/template .xlsx | WPS | `wps_document` + `wps_revision` |
| W3 | POST | `/api/v1/projects/{code}/wps` | Tạo đầu mục WPS | WPS | `wps_document` |
| W4 | POST | `/api/v1/projects/{code}/wps:import` | UPSERT revision từ .xlsx, all-or-nothing | WPS | `wps_document` + `wps_revision` |
| W5 | GET | `/api/v1/wps/{id}` | Chi tiết WPS + mọi revision + files | WPS | 3 bảng WPS |
| W6 | PATCH | `/api/v1/wps/{id}` | Sửa đầu mục (version) | WPS | `wps_document` |
| W7 | DELETE | `/api/v1/wps/{id}` | Xoá mềm đầu mục + revision | WPS | `wps_document` + `wps_revision` |
| W8 | POST | `/api/v1/wps/{id}/revisions` | Tạo revision (clone từ bản khác) | WPS | `wps_revision` |
| W9 | PATCH | `/api/v1/wps/revisions/{id}` | Sửa revision `Draft` | WPS | `wps_revision` |
| W10 | DELETE | `/api/v1/wps/revisions/{id}` | Xoá revision không dùng | WPS | `wps_revision` |
| W11 | POST | `/api/v1/wps/revisions/{id}:approve` | Duyệt; bản Approved cũ → `Obsolete` | WPS | `wps_revision` |
| W12 | POST | `/api/v1/wps/revisions/{id}:obsolete` | Huỷ hiệu lực bản Approved | WPS | `wps_revision` |
| W13 | POST | `/api/v1/wps/revisions/{id}/files` | Upload PDF/file phụ | WPS | `wps_file` |
| W14 | DELETE | `/api/v1/wps/files/{id}` | Xoá metadata file | WPS | `wps_file` |
| W15 | GET | `/api/v1/wps/files/{id}/content` | Tải nội dung file | WPS | `wps_file` |
| W16 | GET | `/api/v1/wps/{id}/usage` | Joint/bản vẽ đang dùng WPS | WPS | `joint` + `wps_revision` |
| W17 | GET/POST | `/wps-review`, `/wps-review:resolve` | Hàng đợi + gán WPS cho joint chưa khớp | WPS | `joint` |

**Tổng: 211 endpoint trong hợp đồng.** Trạng thái thực tế (đo bằng `scripts/verify-api.py` trên server Rust
06/12/2026, sau wave chuẩn hoá mapping + Excel bulk entry + orphan queue): **110 path / 149 operation
được mount và đều trả lời**. Trong đó **128 operation thuộc hợp đồng** (baseline 117
+ `GET /data-control` + `PATCH /data-control/rows` + `GET /qc-grid/{kind}` +
`POST /qc/inspections:record` + export/import/batch + 3 amend + `GET /qc/orphan-joints`) và 4 operation hạ tầng
(`healthz`, `readyz`, `openapi`, catalogue) cộng **17 operation WPS mới** (`/wps`, file, review); **83 endpoint còn lại là contract-only, chưa có route**. Số liệu lấy từ `/openapi/v1.json` của chính instance
đang chạy — catalogue thu hẹp theo `WMS_WRITE_MODULES`, không ước lượng.

| Nhóm | Đã phục vụ | Contract-only | Bảng liên quan (chưa có route) |
|---|---|---|---|
| Auth | 14 | 1 | — (thiếu `GET …/projects/{code}/progress`) |
| Nhóm 1 | 34 | 10 | `assignment`, `register_entry` |
| Nhóm 2 | 0 | 11 | `item`, `item_activity`, `weld_event` |
| Nhóm 2b | 9 | 0 | — |
| Nhóm 3 | 0 | 11 | `ndt_result`, `quality_event`, `punch_item` |
| Nhóm 3b | 25 | 0 | — |
| Nhóm 4 | 12 | 4 | `item_drawing` |
| Nhóm 5 | 7 | 4 | `material_allocation` |
| Nhóm 6 | 0 | 12 | `itp_document`, `itp_line`, `itp_signoff` |
| Nhóm 7 | 0 | 10 | `hse_event`, `permit`, `toolbox_talk` |
| Nhóm 8 | 0 | 4 | `milestone`, nghiệm thu |
| Nhóm 9 | 7 | 5 | `project.register_template`, `export_log`, báo cáo server |
| Nhóm 10 | 1 | 0 | — |
| Đặc biệt | 10 | 10 | `blob`, `blob_upload`, `push_subscription` |
| WPS (mới) | 17 | 0 | - |

Chi tiết từng endpoint: dòng 1–211 của bảng trên (W1–W17 là WPS mới); cột "Còn thiếu" của bản cũ đã bị
xoá vì liệt kê 83 URL làm bảng không đọc được — probe `verify-api.py` in ra danh sách
đầy đủ.

**Những endpoint contract-only đó có bảng trong DB nhưng không có route:**
`itp_document`/`itp_line`/`itp_signoff` (12), `hse_event`/`permit`/`toolbox_talk` (10),
`item`/`item_activity`/`weld_event` (11), `ndt_result`/`quality_event`/`punch_item` (11),
`assignment`/`register_entry` (10), `material_allocation` (4), `blob`/`blob_upload` (10),
`milestone` (2), `acceptance` (2), `push_subscription` (2), `alerts` (2),
`register-template`/`export-logs`/`reports` (5). Trước khi xây, nhóm 2/3/1 cần quyết
định nghiệp vụ: **xây trục `item` hay retire nó** cho khớp pipeline weld-map mà §3.2b
đã chốt (§D17/D18).

**Catalogue đang phục vụ:** `GET /openapi/v1.json` — mô tả đúng những route mà
instance này đang mount, nên nó thu hẹp theo `WMS_WRITE_MODULES`. Script
`scripts/verify-api.py` đọc tài liệu này và gọi từng operation: mọi route trả
đúng (401/400/415/204), **0 lỗi 500**.

**Hai probe `/healthz` + `/readyz` nằm ngoài `/api/v1` (§1.10), không tính vào tổng này.**
Server Rust (`wms-server`) phục vụ đúng bề mặt API của server .NET và thêm **hai** endpoint
mới: `POST …/joint-production:submit-batch` và `GET …/weld-summary` (02/12/2026). Nó cũng
đã phủ Weld Map reads (settings, rows, batches, source rows) và các route ghi Materials
create/update/delete (§3.5); mọi route ghi vắng khỏi router khi flag tắt, kể cả khi URL đúng.

> **Lịch sử:** trước 02/12/2026 dòng này ghi *"109 đã triển khai trong
> `src/WMS.Server/Endpoints/`"*. Thư mục đó không còn tồn tại (repo Rust-only từ
> 01/12/2026, xem `docs/dotnet-removed.md`), nên con số không còn ai kiểm chứng được.
> Bảng trên là kết quả probe trực tiếp, đo lại được bằng
> `python scripts/verify-api.py http://127.0.0.1:5233`.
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
| **D17** | Pipeline sản xuất (31/10/2026) neo vào **natural key của weld map** (`weld_map_drawing_no` + `joint_no`), KHÔNG vào `weld_map_row.id` hay trục `item` | Sổ weld map nhập lại theo batch (một mối hàn = nhiều dòng id khác nhau) và trục `item` còn 2 câu hỏi mở chặn W2-05. Neo natural key thì trạng thái bước sống qua mọi lần import, không phụ thuộc quyết định chưa chốt |
| **D18** | Trạng thái pipeline **suy dẫn, không lưu**: bước hiện tại = bước đầu tiên chưa đạt, tính mỗi lần đọc bằng `JointStageRules` | Lưu trạng thái là giữ hai sự thật (sự kiện + trạng thái) phải tự đồng bộ mãi. Suy dẫn còn cho phép mở lại bước đã đạt (ghi Failed vào bước đó) mà không cần logic "rollback" |
| **D19** | Quyền mới `production.view` / `production.edit` — catalogue là code, bản gán seed trong 0008 | Nhóm quyền riêng cho pipeline (không mượn `quality.*`): người ghi kết quả cắt/ráp là xưởng, người phê duyệt NDE là QC — hai việc, hai vai trò. Seed 0008 gán theo đúng tinh thần 0006 |
| **D20** | Báo cáo tiến độ xuất **3 định dạng xlsx/pdf/docx** tại `GET …:export` (mẫu `GET /welders:export`), không đi qua blob store | Blob store (W2-13) chưa dựng; báo cáo là file dùng một lần, tải về là xong. Nội dung gom MỘT chỗ (`JointProductionReportBuilder`) để 3 format không lệch nhau; chữ trong báo cáo là tiếng Việt vì khách đọc |
| **D21** | Dashboard dự án (05/11/2026) **suy dẫn khi đọc**, không có bảng tổng hợp; phần cảnh báo chứng chỉ/task là **toàn công ty** và UI phải ghi rõ | Cùng lý do D18: một bảng tổng hợp là sự thật thứ hai phải đồng bộ với mọi write. `certificate` và `task` không có `project_id`, nên gán số của chúng cho dự án sẽ là bịa ra một liên kết schema không có. Dashboard dùng chung `JointProductionMapping` với màn Production để hai nơi không thể lệch |
| **D22** | QC vertical slice (25/11/2026) là **evidence layer append-only theo natural key weld map**, không phải trạng thái pipeline thứ hai; chưa phải toàn bộ QC plan | `weld_map_row.id` đổi khi import lại, nên hồ sơ QC phải sống theo `(project_id, weld_map_drawing_no, joint_no)`. Request/result/defect/repair/hold là fact; chỉ hai link suy dẫn `result_inspection_id`/`reexam_inspection_id` chuyển `NULL → fact id` trong transaction ghi. Summary suy dẫn bằng `InspectionLifecycleRules`; QC không tự ghi `joint_stage_event`. Maker-checker chặn người đặt hold tự release nó. Idempotency áp dụng cả bảy write và ràng buộc user-scope từ 0010. Chỉ ghi nhận API/lifecycle; UI, import/export, qualification-range gate và job approval vẫn chưa làm |
| **D23** | Write pilot Rust (28/11/2026): **Materials create/update/delete** và `joint-production:record` được phép ghi từ `wms-server`, mount khi `WMS_ENABLE_WRITES=true`; không thêm endpoint mới vào hợp đồng | Strangler một module một lần: registers đã parity đọc, nên Materials là bảng ghi đầu tiên; Production là sự kiện append-only nên là bảng thứ hai, dùng chung `wms_core` pipeline rule với dashboard. Flag đọc "permissive" (`true`/`1`/`yes`) — giá trị sai KHÔNG bật ghi ngầm; route vắng mặt khỏi router khi flag tắt (không phải 403) để một deployment chưa qua gate không lộ đường ghi. Path/envelope/status giống hệt .NET ⇒ client không đổi code; **chưa** port import/export/allocations, mọi bảng khác vẫn .NET ghi duy nhất |
| **D24** | Bàn giao hai phe (02/12/2026): `joint_stage_event.status` thêm `Submitted`; `:record` chọn quyền theo status; pipeline 7 bước (thêm `DimensionAfterWelding`); REJ về bước trước, riêng Visual giữ Visual; `:submit-batch` cho lô | Một người ghi không còn là "QC nghiệm thu": Construction gửi, QC chấm, mỗi nửa một quyền. Bước hiện tại vẫn suy dẫn, không lưu. `Dimension` giữ mã lưu để không phá 18 dòng cũ và file import; nhãn hiển thị mới là "Dim Before Welding". `production.edit` thành reserved, thay bằng `production.submit` + `production.judge` |
| **D25** | Sổ tổng hợp chỉ đọc (02/12/2026): `GET …/weld-summary` suy dẫn từ CÙNG ledger pipeline + bảng QC (4 query cho toàn dự án, không query theo dòng); desktop có 3 mục nav Weld Map / Weld Production Control / Weld Summary, màn QC chi tiết mở từ board | Không lưu trạng thái thứ hai. Mọi ghi pipeline/QC phải invalidate prefix `weld-summary` — nếu sót, sổ tổng hợp phục vụ dữ liệu cũ vô thời hạn |
| **D26** | Request NDT (02/12/2026): `qc_ndt_request` là header + các `qc_inspection` Pending; xuất workbook đúng shape import QC để nhà thầu điền rồi import lại; `:apply` mới ghi verdict NDT. Thêm method PAUT (weld map có PAUTPercent) vào catalogue + CHECK DB | Không lưu kết quả trên header — một sự thật là `qc_inspection_result`. Một file đi hai chiều (xuất/nhập) nên không có định dạng thứ hai. REJ ở NDT vẫn xử lý qua QC repair, không tạo bước pipeline mới |
| **D27** | QC Data Control (02/12/2026, chỉnh 05/12/2026): `GET /data-control` trả 104 cột theo catalogue code; `PATCH /data-control/rows` **chỉ** sửa metadata weld map + report document (`report_no/date/notes`); 6 cột request Fit-up/Visual và 3 cột header NDT bị đóng băng; QC result append-only qua dialog; thêm `MTAG`, `report_document` + link, cột weld map cho Location/Weld Position/... | Column catalogue là hợp đồng với file khách, test đòi đủ 104/36 header. Không lưu bảng summary; Status/Error/Modified/Technician suy dẫn. Data Control dùng chung read model với Weld Summary |
| **D28** | Ba sổ workbook QC (03/12/2026, chỉnh 05/12/2026): `GET /qc-grid/{kind}` trả 21/31/23/36 cột đúng tên file Excel; bốn cột nhận dạng (có `Joint No.`) đóng băng; **toàn bộ bốn sổ chỉ đọc** — không còn cột nào được PATCH từ lưới; Weld Summary có thêm chế độ grid cạnh board | Không tạo bảng/report mới cho ba workbook — mọi giá trị đều chiếu từ read model chung của Data Control. Mỗi grid mới phải có nhánh invalidate riêng trong `wms_sync::cache_keys`, nếu không desktop sẽ hiện dữ liệu cũ. |

| **D29** | NDT Report (03/12/2026): tab **NDT Report** là sổ 23 cột per-joint; double-click mở dialog 6 method (UT/PAUT/RT/MT/PT/MTAG); nhập report no/date/result/technician/standard/clause/defects; workflow queue/export/apply/import chuyển vào drawer **NDT Requests**; một report ghi qua `POST /qc/inspections:record` | Tách "điều phối request" khỏi "nhập báo cáo" — hai công việc khác nhau. Không thêm bảng NDT: dùng `qc_inspection`/`qc_inspection_result`; mỗi method một report, không gộp 6 method vào một số báo cáo. Report trùng số cùng joint/method là replay, khác joint/method là 422. |
| **D30** | Đóng băng cột request/header (05/12/2026): 6 ô `fitUpRequestNo/Date/Remark`, `visualRequestNo/Date/Remark` và 3 ô `ndtRequestNo/Date/Remark` bị từ chối với `422 validation_failed` (fieldErrors); `PATCH /data-control/rows` không còn ghi `qc_inspection` hay `qc_ndt_request`; desktop không đánh dấu các ô này editable | `qc_inspection` là evidence append-only (trigger DB chặn mọi UPDATE), còn header NDT là tài nguyên dùng chung cho mọi joint trong request — sửa từ một dòng lưới phải đổi tất cả; sửa request qua màn Request NDT, sửa request QC qua endpoint amend mới |
| **D31** | Chuẩn hoá joint/requirement (05/12/2026): `joint` + `spool` canonical (0026/0039), `joint_ndt_requirement` numeric là **nguồn số duy nhất** với trigger `0039` đồng bộ mọi writer (`'1'` = 100%, ô mơ hồ `needs_review`), `inspector_user_id` FK theo tài khoản thao tác (0028 + ghi), amend 2 bước maker-checker (0029/0038), `qc_inspection.attempt_no` (0034), `GET /qc/orphan-joints` | Không còn parser phần trăm thứ hai trong service: Data Control, QC summary, NDT request và Weld Summary đều đọc cùng phép chiếu số qua `wms_core::quality::required_methods` (LAM closes on UT). Trigger thay vì service sync vì fixture SQL/import đều phải giữ bất biến. Inspector free-text của file nhà thầu bị bỏ qua + warning: người nhập là inspector của hồ sơ. Orphan chỉ đọc để người quyết, không tạo joint giả |
| **D32** | `LAM` = UT lamination check (05/12/2026): `inspection_method("LAM") = "UT"` (không thêm method NDT thứ 11); khi `%LAM > 0`, `Status` chỉ `Completed` khi có **UT `Accept`** **và** `report_document` kind `Lamination` mang `report_no`, thiếu ⇒ `Error Info` = `Missing lamination report`. Luật nằm trong `wms-core`, dùng chung cho Data Control, QC summary/job approval và Weld Summary | Khách nhận báo cáo lamination riêng dù kỹ thuật là UT, nên yêu cầu phải có 2 nửa: chứng từ thi hành (UT) + deliverable (báo cáo). Gộp LAM thẳng thành UT rồi bỏ qua báo cáo sẽ cho phép `Completed` sớm khi Joint chỉ có UT mối hàn. `laminationRequestNo/Date`, `laminationResult` vẫn chưa có nguồn — chỉ làm khi mở module Lamination (thêm method `LAM` vào catalogue + CHECK DB + UI) |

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
| **Q11** | Có cần endpoint xem lịch sử thay đổi? | Có — `GET /api/v1/audit` (lọc) + `GET /api/v1/audit/{id}` đã mở; bảng tổng §6 | **Đã mở** (đường `/audit`, không phải `/audit-logs`); vẫn giữ nguyên "không mở endpoint GHI cho client" |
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
