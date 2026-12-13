# Hợp đồng REST của WMS

**Để biết một route đã triển khai chưa, xem bảng §6** và `GET /openapi/v1.json` của đúng server.
[Router Axum](../rust/wms-server/src/routes/router.rs) quyết định đường dẫn, phương thức và chế độ ghi.
Đối chiếu dữ liệu với [wms-contract](../rust/wms-contract/src/), handler và [test tích hợp](../rust/wms-server/tests/).
Các đề xuất trong §3–4 hoặc phụ lục không có trong §6 chưa phải API cho client sử dụng.

- Sửa API theo [hướng dẫn server](../rust/wms-server/AGENTS.md). Giữ mô tả nghiệp vụ và bảng §6 cùng commit.
- Xem [luật nghiệp vụ](../rust/wms-core/AGENTS.md), [quyền](admin-panel.md), [đồng bộ](desktop-sync-rules.md) và [schema](../db/AGENTS.md) theo phần thay đổi.

## 0. Nguyên tắc bất di bất dịch

| # | Nguyên tắc | Hệ quả cho client |
|---|---|---|
| P1 | **Server là nguồn sự thật duy nhất.** Không có replication, không tombstone, không `uid` toàn cục | Client không bao giờ tự quyết dữ liệu nào là "đúng". Change feed (§5.4) chỉ báo "có đổi" — nó không mang dữ liệu và không phải replication |
| P2 | **Một cơ chế xung đột duy nhất: cột `version`** (optimistic concurrency) | Client luôn gửi `version` của dòng nó đang nhìn thấy |
| P3 | **Không có chính sách merge.** Không bao giờ tự động trộn hai bản | `409 conflict` yêu cầu người dùng quyết định. Với `idempotency_key_reuse`, xem §1.7 |
| P4 | **Luật nghiệp vụ nằm ở `wms-core`**, server và client gọi **cùng một bộ luật** | Client có thể hiển thị cảnh báo trước khi gửi, nhưng **server mới là nơi quyết định** |
| P5 | **Sự kiện chỉ thêm dòng; dữ liệu chính dùng `version`** | Xem bảng phân loại ở §1.2 |
| P6 | **`milestone` là server-only** — không có endpoint ghi cho client | Xem §3.8 |
| P7 | **File phải lên server.** DB giữ `sha256` + kích thước, không giữ "đường dẫn trên đĩa người dùng" | Xem §4.3 |

---

## 1. Nguyên tắc chung

### 1.1 Base path, định dạng, quy ước

- Base path: **`/api/v1`**. Ngoại lệ là các probe hệ thống và OpenAPI ở §6.
- Mã hoá: **UTF-8**. Request/response `Content-Type: application/json` (`charset=utf-8` là tuỳ chọn).
- JSON: **camelCase** cho tên field (`qtyPlanned`, `weldedDate`, `clientOperationId`).
  Giá trị **enum giữ nguyên chữ hoa chữ thường như trong `wms-contract`** (`Joint`, `InProgress`,
  `Accept`, `Pre-Qualified`, `HotWork`, `Passed`, `N/A`) — vì server và client dùng chung hằng số.
- Ngày: **ISO-8601**. Ngày không có giờ → `yyyy-MM-dd` (ngày thuần).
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

| Mô hình | Khi thay đổi | Ví dụ |
|---|---|---|
| A · Chỉ thêm | Ghi sự kiện mới. Không xung đột version. Lỗi nghiệp vụ trả 422, key dùng sai vẫn xử lý theo §1.7 | `joint_stage_event`, `qc_inspection_result`, `qc_hold_event`, `export_log` |
| B · Kiểm tra phiên bản | Khi sửa hoặc xóa, gửi `version` đang thấy. Lệch phiên bản trả 409. Bảo toàn cột không có trong PATCH | `welder`, `certificate`, `drawing`, `material_item`, `task`, `project` |

> **Bằng chứng QC** dùng mô hình A với các bảng
> `qc_inspection`, `qc_inspection_result`, `qc_inspection_defect`, `qc_repair`,
> `qc_hold_event` — project-scoped, neo natural key weld map
> `(project_id, weld_map_drawing_no, joint_no)`, **không** dùng `weld_map_row.id`.
> Chỉ hai link `result_inspection_id` / `reexam_inspection_id` được phép chuyển
> `NULL → fact id` trong transaction ghi; mọi nội dung fact khác là immutable.
> Trạng thái QC là suy dẫn từ evidence, không lưu cột `Status` thủ công (xem §3.3b).

### 1.3 Optimistic concurrency và hình dạng `409 Conflict`

Mọi dòng thuộc mô hình B có cột `version INTEGER NOT NULL DEFAULT 1` và **luôn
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
   trùng key đang chạy nhưng chưa có response cũng nhận `409 idempotency_key_reuse`; client dừng tự động gửi lại và giữ lệnh để đối chiếu theo §5.1.

`Idempotency-Key` phải là **UUID**, không phải timestamp — vì hai thiết bị có thể gửi cùng lúc.

**Toàn bộ 7 endpoint ghi QC** (create request, record result, add defect, create repair, set hold,
release hold) dùng middleware này. Gửi lại đúng method/path/bytes và cùng user trả nguyên response
`201` cũ + `Idempotent-Replay: true`, không tạo thêm fact/audit; đổi user hoặc dùng key cho QC khác
là `409 idempotency_key_reuse`.

### 1.8 Envelope của response ghi — bám sát `MutationResult<T>`

Server tái dùng đúng shape của `MutationResult<T>` để client và server
thống nhất tên trường (tên field giữ nguyên: `Outcome` → `outcome`, `FieldErrors` →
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

Hai probe nằm ngoài `/api/v1` và được tính trong bảng §6.

| Phương thức | Ý nghĩa | Phản hồi |
|---|---|---|
| `GET /healthz` | Process còn sống | 200, body rỗng |
| `GET /readyz` | Server nhận request và PostgreSQL trả lời `SELECT 1` | 200 với `{"status":"ready"}`, hoặc 503 khi drain hay DB không sẵn sàng |

Xem [handler](../rust/wms-server/src/routes.rs). Không trả chi tiết kết nối hoặc lỗi SQL trong probe.

---

## 2. Xác thực & phân quyền

### 2.1 Tài khoản nội bộ

[Handler xác thực](../rust/wms-server/src/routes/auth.rs) dùng tài khoản ứng dụng trên PostgreSQL.

| Endpoint | Việc | Ghi chú |
|---|---|---|
| `POST /api/v1/auth/login` | `{ username, password, deviceLabel? }` ⇒ token | Sai mật khẩu 5 lần ⇒ khoá 60 giây (`LoginPolicy`). Token trả về mang `orgId` của tài khoản |
| `POST /api/v1/auth/refresh` | `{ refreshToken }` ⇒ token mới | **Xoay vòng**: token cũ hết hiệu lực ngay. Phiên lệch tổ chức với tài khoản bị từ chối |
| `POST /api/v1/auth/logout` | kết thúc phiên của token | Không cần body |
| `GET /api/v1/me` | ai tôi là, được làm gì | Trả `orgId`, `projectCodes` và quyền cấp công ty trong `can`, xem §2.3 |
| `GET /api/v1/users` | danh sách tài khoản | **Admin**, chỉ tài khoản cùng tổ chức |
| `POST /api/v1/users` | tạo tài khoản | **Admin** |
| `PATCH /api/v1/users/{id}` | sửa (tên, vai trò, khoá, dự án) | **Admin**; khoá ⇒ mọi phiên của tài khoản đó bị thu hồi |
| `POST /api/v1/users/{id}/password` | đổi mật khẩu | Của chính mình thì không cần Admin; đổi xong mọi phiên bị thu hồi |
| `GET /api/v1/users/{id}/sessions` | các phiên đang mở | Của chính mình thì không cần Admin |

Giữ Admin đang hoạt động cuối cùng trong từng org theo [luật tài khoản](../rust/wms-core/src/security/account_rules.rs).
Đọc [quản trị](admin-panel.md) trước khi đổi vai trò, mật khẩu hay phiên.
Admin ứng dụng đầu tiên dùng `wms-server --bootstrap-admin admin` với `WMS_BOOTSTRAP_PASSWORD`.
`wms-manager setup` chỉ tạo SuperAdmin của manager.

### 2.2 Vai trò và phạm vi dự án

- Tài khoản app có vai trò toàn cục `Admin` hoặc `Operator`. Vai trò dự án nằm trong `project_member`.
- Tra mã dự án trong org hiện hành, loại bản ghi đã xóa trước khi xét quyền. Thiếu, ngoài org hoặc đã xóa trả 404. Thiếu membership hoặc quyền trong cùng org trả 403.
- [Catalogue](../rust/wms-core/src/security/project_permissions.rs) quy định key có hiệu lực. `production.edit` để dành. Construction dùng `production.submit`, QC dùng `production.judge`. WPS dùng `wps.view` và `wps.edit`.
- [permission_gate::ensure](../rust/wms-server/src/permission_gate.rs) kiểm tra phạm vi và quyền thao tác. QC dùng `quality.view`, `quality.edit` và `quality.approve` theo nghiệp vụ. Giữ luật maker-checker kể cả khi người dùng có quyền duyệt.

### 2.3 `GET /api/v1/me`

Ví dụ theo [MeBody và MeCapabilities](../rust/wms-server/src/routes/auth.rs) cho một Operator.

```json
{
  "id": 102,
  "orgId": 1,
  "username": "nva",
  "displayName": "Nguyễn Văn A",
  "role": "Operator",
  "authenticationMethod": "Password",
  "projectCodes": ["P1234"],
  "can": {
    "manageUsers": false,
    "managePeople": false,
    "manageTasks": false,
    "exportSensitive": false,
    "restoreBackup": false,
    "deleteProject": false,
    "clearData": false
  }
}
```

`can` phản ánh quyền cấp công ty. Server trả các cờ này là true cho Admin.
Client lấy danh sách hiển thị từ `GET /api/v1/projects`. Server kiểm tra quyền theo từng dự án ở §2.2.

## 3. Endpoint theo nhóm nghiệp vụ

> Chỉ các cặp phương thức và đường dẫn trong §6 đã được đăng ký. Các phần mô tả khác giữ lại để tham khảo thiết kế.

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
`ManagePeople`; mọi export roster/certificate yêu cầu `can.exportSensitive` (§2.3).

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

**Khác biệt nghiệp vụ cần giữ khi thay đổi dữ liệu thợ và chứng chỉ**

| # | Hồ sơ trước đây | Cách xử lý |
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

### 3.2 Dữ liệu sản xuất

[Migration 0042](../db/migrations/0042_drop_deprecated_tables.sql) đã bỏ các bảng `item`, `item_activity` và `weld_event`. Dùng pipeline theo mối hàn ở §3.2b.

### 3.2b Pipeline sản xuất theo mối hàn

Bảng: `joint_stage_event` (mô hình A — append-only, không `version`, không xung đột version)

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
| PATCH | `/api/v1/projects/{code}/data-control/rows` | `{drawingNo, jointNo, version, values, reportVersions?}` | row sau khi sửa; **chỉ** metadata weld map + report document (`report_no/date/notes`) được ghi; request Fit-up/Visual và header NDT bị đóng băng; QC result append-only | `403` thiếu `weldmap.edit`/`quality.edit`; `409` version; `422` cột derived/evidence/frozen (`fieldErrors`) |
| GET | `/api/v1/projects/{code}/data-control:export` | `template=true` | workbook .xlsx 104 cột đúng header khách; ghi `export_log` | `quality.view` |
| POST | `/api/v1/projects/{code}/data-control:import` | multipart `file`, `dryRun=true` | metadata-only (weld map + report document), `rowErrors` theo dòng Excel; cột evidence/frozen bị từ chối | `weldmap.edit` + `quality.edit` |
| PATCH | `/api/v1/projects/{code}/data-control/rows:batch` | `{rows:[{drawingNo, jointNo, version, values, reportVersions?}]}` | nhiều dòng / 1 transaction / 1 lần load; `409` version | `weldmap.edit` + `quality.edit` |
| POST | `/api/v1/projects/{code}/qc/amendments` | `{inspectionId, reason, …fields}` | `201` amendment `Prepared`; bản gốc không đổi | `quality.edit`; tự duyệt bị chặn |
| POST | `/api/v1/projects/{code}/qc/amendments/{tail}` | `{note}` | `201` amendment `Applied`; giá trị hiệu lực do `qc_data` suy dẫn | `quality.approve`; khác người đề xuất |
| GET | `/api/v1/projects/{code}/qc/amendments/list` | `inspectionId=` | lịch sử amend của joint | `quality.view` |
| POST | `/api/v1/projects/{code}/ndt-requests` | `{joints:[{weldMapDrawingNo,jointNo}], requestDate?, requestNo?, issuedTo?, notes?}` | `201` + request (header + dòng Pending) | `403` thiếu `quality.edit`; dòng không ở NDT vào `skipped` |
| GET | `/api/v1/projects/{code}/ndt-requests` | — | list request, mới nhất trước | `quality.view` |
| GET | `/api/v1/projects/{code}/ndt-requests/{id}` | — | request + lines | `404` |
| GET | `/api/v1/projects/{code}/ndt-requests/{id}/export` | — | workbook .xlsx đúng shape import QC để nhà thầu điền | `quality.view`; `404` |
| POST | `/api/v1/projects/{code}/ndt-requests/{id}/apply` | — | `200` + `{passed, failed, notReady}` | `422` khi báo cáo chưa đầy đủ; cần `quality.edit` + `production.judge` |

Data Control trả reportVersions theo loại báo cáo (ví dụ Summary), mỗi mục gồm reportId và version. Khi sửa ngày/ghi chú của báo cáo đã liên kết, gửi lại đúng phiên bản đã đọc. Nếu báo cáo đổi, API trả 409 report_document và Desktop giữ bản nháp. Gắn số báo cáo sẵn có không sửa ngày/ghi chú của báo cáo đích. Workbook vẫn tạo và ghép báo cáo, nhưng từ chối ghi đè metadata của báo cáo dùng chung hoặc chưa liên kết; lỗi nêu số dòng và không ghi dở cả file.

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

### 3.3 NDT và chất lượng

Bảng `ndt_result` và `quality_event` đã được bỏ ở 0042. Dùng `qc_inspection_result` và `qc_repair` theo §3.3b.

### 3.3b QC theo mối hàn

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

Đối với PATCH bản vẽ, bỏ qua issueDate, receivedDate hoặc supersedesId sẽ giữ giá trị cũ; gửi null sẽ xóa giá trị tương ứng.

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

Các route tạo, sửa, xóa và nhập vật tư chỉ có khi bật ghi. Đọc chi tiết, danh sách và xuất có trong cả hai chế độ.
Xem [ghi vật tư](../rust/wms-server/src/materials/write.rs), [handler import](../rust/wms-server/src/routes/imports.rs) và [test](../rust/wms-server/tests/materials_write.rs).
Giữ audit trong transaction, version theo §1.3 và idempotency theo §1.7.

Đối với PATCH vật tư, bỏ qua qty hoặc receivedDate sẽ giữ giá trị cũ; gửi null sẽ xóa giá trị tương ứng. Số hoặc ngày hợp lệ được lưu như giá trị mới.

### 3.6 (đề xuất) Nhóm 6 — ITP & nghiệm thu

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

### 3.7 (đề xuất) Nhóm 7 — HSE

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

### 3.8 (đề xuất) Nhóm 8 — Nghiệm thu & thanh toán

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

Đọc task chỉ cần đăng nhập; mọi write task yêu cầu `can.manageTasks` (§2.3).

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

### 4.3 (đề xuất) Blob — lưu file, content-addressed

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

### 4.4 (đề xuất) Cảnh báo & thông báo — **do server gửi**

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

## 5. Đồng bộ desktop

### 5.1 Hàng chờ ghi cục bộ

Dùng [quy tắc đồng bộ](desktop-sync-rules.md) cho thứ tự, retry, xử lý lỗi và kiểm tra UI.
Khi server không trả lời, cùng một thao tác phải được gửi lại với đúng body và key theo §1.7.
Không tự hợp nhất phiên bản. `409 conflict` cần người dùng xử lý, `409 idempotency_key_reuse` cần đối chiếu lệnh đã đóng gói.

### 5.2 Cache đọc

Dùng cache theo origin, chỉ fallback khi lỗi đường truyền. Mọi phản hồi HTTP từ server được chuyển về UI.
Xem [cached_get](../rust/wms-api/src/outbox.rs) và [invalidate_for](../rust/wms-sync/src/cache_keys.rs).

### 5.3 File

Import, export và tải nội dung file cần kết nối với server. Xem [client file](../rust/wms-api/src/files.rs).

### 5.4 Change feed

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
   client lùi stamp **2 phút** **lúc GỬI**, không lưu giá
   trị đã lùi (lùi rồi lưu là mỗi lượt trôi ngược 2 phút).
4. **`hasMore: true`** nghĩa là trang bị cắt: hỏi tiếp bằng **`cursor: nextCursor`**, `since`
   giữ nguyên. Client lặp tới khi `hasMore: false` rồi mới ghi cursor đã lưu. Nếu ngừng đọc khi vẫn `hasMore` ⇒ **giữ cursor cũ** (những entry đã xoá cache vẫn áp, nhưng
   không được tuyên bố đã đọc hết backlog).
5. **Thiếu `since` = "từ bây giờ"**, không phải "từ đầu": trả `changes: []` và `serverTime`,
   để lần hỏi đầu tiên của một máy mới không kéo cả lịch sử về.
6. **`cursor` không đúng định dạng ⇒ 400 `validation_failed`.** Đoán một biên giới lạ là bỏ
   sót hoặc lặp hàng mà client không thể biết cái nào.
7. **Quyền:** feed cấp công ty chỉ cần đăng nhập (giống mọi endpoint trên các bảng đó). Feed
   cấp dự án đi qua `ensure_can_access` **và** lọc theo `drawing.view` / `material.view` /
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
11. Feed công ty và dự án giới hạn theo org. Với dự án, xác minh `code + org_id + deleted_at IS NULL` trước membership. Loại entity không có quyền xem sau khi xác định phạm vi. Giữ thứ tự bảng của [catalogue](../rust/wms-server/src/changes/catalogue.rs) ngay cả khi lọc quyền.
    Cursor `v1|ticks|tableOrder|id` mã hóa base64url không padding. Ticks tính theo đơn vị 100 ns từ 0001-01-01 UTC.

## 6. Bảng endpoint của server Rust

[verify-api.py](../scripts/verify-api.py) đọc OpenAPI sau khi server khởi động. Cột phương thức ghi rõ các thao tác trên từng đường dẫn. Khi bật ghi, dùng cả hai bảng.
`WMS_ENABLE_WRITES=false|0|no` chỉ giữ bảng đầu. Đăng nhập, làm mới và đăng xuất vẫn có mặt.

Từ gốc repo, chạy trên bản build vừa sửa. `--check-docs` đối chiếu các route ở chế độ đang chạy.
`--update-docs` cần server thử bật ghi và chỉ thay nội dung giữa hai mốc OpenAPI.

```powershell
python scripts/verify-api.py http://127.0.0.1:5233 --update-docs
python scripts/verify-api.py http://127.0.0.1:5233 --check-docs
```

<!-- wms-openapi:start -->

### Có ở cả hai chế độ (75 operation)

| Nhóm | Đường dẫn | Phương thức |
|---|---|---|
| Attachments | `/api/v1/attachments` | GET |
| Attachments | `/api/v1/attachments/{id}` | GET |
| Audit | `/api/v1/audit` | GET |
| Audit | `/api/v1/audit/{id}` | GET |
| Auth | `/api/v1/auth/login` | POST |
| Auth | `/api/v1/auth/logout` | POST |
| Auth | `/api/v1/auth/refresh` | POST |
| Auth | `/api/v1/me` | GET |
| Dashboard | `/api/v1/projects/{code}/dashboard` | GET |
| DataControl | `/api/v1/projects/{code}/data-control` | GET |
| DataControl | `/api/v1/projects/{code}/data-control:export` | GET |
| Drawings | `/api/v1/drawings/{id}` | GET |
| Drawings | `/api/v1/projects/{code}/drawings` | GET |
| Drawings | `/api/v1/projects/{code}/drawings:export` | GET |
| Materials | `/api/v1/materials/{id}` | GET |
| Materials | `/api/v1/projects/{code}/materials` | GET |
| Materials | `/api/v1/projects/{code}/materials:export` | GET |
| Notifications | `/api/v1/notifications` | GET |
| Notifications | `/api/v1/notifications/{id}` | GET |
| Production | `/api/v1/projects/{code}/joint-production` | GET |
| Production | `/api/v1/projects/{code}/joint-production/events` | GET |
| Production | `/api/v1/projects/{code}/joint-stages:export` | GET |
| Production | `/api/v1/projects/{code}/qac-batches` | GET |
| Production | `/api/v1/projects/{code}/weld-map-rows` | GET |
| Production | `/api/v1/projects/{code}/weld-summary` | GET |
| Production | `/api/v1/qac-batches/{id}/rows` | GET |
| Projects | `/api/v1/projects` | GET |
| Projects | `/api/v1/projects/{code}` | GET |
| Projects | `/api/v1/projects/{code}/field-sets/{entity}` | GET |
| Projects | `/api/v1/projects/{code}/weld-map-settings` | GET |
| QC | `/api/v1/projects/{code}/ndt-requests` | GET |
| QC | `/api/v1/projects/{code}/ndt-requests/{id}` | GET |
| QC | `/api/v1/projects/{code}/ndt-requests/{id}/export` | GET |
| QC | `/api/v1/projects/{code}/qc-grid/{kind}` | GET |
| QC | `/api/v1/projects/{code}/qc/amendments/list` | GET |
| QC | `/api/v1/projects/{code}/qc/holds` | GET |
| QC | `/api/v1/projects/{code}/qc/inspections` | GET |
| QC | `/api/v1/projects/{code}/qc/inspections/{id}/defects` | GET |
| QC | `/api/v1/projects/{code}/qc/inspections:export` | GET |
| QC | `/api/v1/projects/{code}/qc/jobs/{id}` | GET |
| QC | `/api/v1/projects/{code}/qc/jobs/{id}:report` | GET |
| QC | `/api/v1/projects/{code}/qc/joints/{drawingNo}/{jointNo}/summary` | GET |
| QC | `/api/v1/projects/{code}/qc/orphan-joints` | GET |
| Reports | `/api/v1/projects/{code}/joint-production:export` | GET |
| Reports | `/api/v1/projects/{code}/qc/report` | GET |
| Reports | `/api/v1/projects/{code}/weld-summary:report` | GET |
| Sync | `/api/v1/changes` | GET |
| Sync | `/api/v1/projects/{code}/changes` | GET |
| System | `/healthz` | GET |
| System | `/openapi/v1.json` | GET |
| System | `/readyz` | GET |
| Tasks | `/api/v1/tasks` | GET |
| Tasks | `/api/v1/tasks/{id}` | GET |
| Users | `/api/v1/users` | GET |
| Users | `/api/v1/users/{id}` | GET |
| Users | `/api/v1/users/{id}/sessions` | GET |
| WPS | `/api/v1/projects/{code}/wps` | GET |
| WPS | `/api/v1/projects/{code}/wps-review` | GET |
| WPS | `/api/v1/projects/{code}/wps:export` | GET |
| WPS | `/api/v1/wps/files/{id}/content` | GET |
| WPS | `/api/v1/wps/{id}` | GET |
| WPS | `/api/v1/wps/{id}/usage` | GET |
| Workforce | `/api/v1/certificates` | GET |
| Workforce | `/api/v1/certificates/{id}` | GET |
| Workforce | `/api/v1/certificates/{id}/standing` | GET |
| Workforce | `/api/v1/certificates:export` | GET |
| Workforce | `/api/v1/welders` | GET |
| Workforce | `/api/v1/welders/{id}` | GET |
| Workforce | `/api/v1/welders/{id}/availability` | GET |
| Workforce | `/api/v1/welders/{id}/availability/blocks` | GET |
| Workforce | `/api/v1/welders/{id}/certificates` | GET |
| Workforce | `/api/v1/welders/{id}/employment` | GET |
| Workforce | `/api/v1/welders/{id}/readiness` | GET |
| Workforce | `/api/v1/welders/{id}/training` | GET |
| Workforce | `/api/v1/welders:export` | GET |

<!-- wms-openapi:writes -->

### Chỉ khi bật ghi (75 operation)

| Nhóm | Đường dẫn | Phương thức |
|---|---|---|
| Attachments | `/api/v1/attachments` | POST |
| Attachments | `/api/v1/attachments/{id}` | DELETE, PATCH |
| DataControl | `/api/v1/projects/{code}/data-control/rows` | PATCH |
| DataControl | `/api/v1/projects/{code}/data-control/rows:batch` | PATCH |
| DataControl | `/api/v1/projects/{code}/data-control:import` | POST |
| Drawings | `/api/v1/drawings/{id}` | DELETE, PATCH |
| Drawings | `/api/v1/projects/{code}/drawings` | POST |
| Drawings | `/api/v1/projects/{code}/drawings:import` | POST |
| Materials | `/api/v1/materials/{id}` | DELETE, PATCH |
| Materials | `/api/v1/projects/{code}/materials` | POST |
| Materials | `/api/v1/projects/{code}/materials:import` | POST |
| Notifications | `/api/v1/notifications/{id}:acknowledge` | POST |
| Notifications | `/api/v1/notifications/{id}:reschedule` | POST |
| Production | `/api/v1/projects/{code}/joint-production:record` | POST |
| Production | `/api/v1/projects/{code}/joint-production:submit-batch` | POST |
| Production | `/api/v1/projects/{code}/joint-stages:import` | POST |
| Production | `/api/v1/projects/{code}/weld-map-rows:import` | POST |
| Projects | `/api/v1/projects` | POST |
| Projects | `/api/v1/projects/{code}` | PATCH |
| Projects | `/api/v1/projects/{code}/field-sets/{entity}` | PUT |
| Projects | `/api/v1/projects/{code}/weld-map-settings` | PUT |
| QC | `/api/v1/projects/{code}/ndt-requests` | POST |
| QC | `/api/v1/projects/{code}/ndt-requests/{id}/apply` | POST |
| QC | `/api/v1/projects/{code}/qc/amendments` | POST |
| QC | `/api/v1/projects/{code}/qc/amendments/{tail}` | POST |
| QC | `/api/v1/projects/{code}/qc/holds` | POST |
| QC | `/api/v1/projects/{code}/qc/holds/{id}:release` | POST |
| QC | `/api/v1/projects/{code}/qc/inspections` | POST |
| QC | `/api/v1/projects/{code}/qc/inspections/{id}/defects` | POST |
| QC | `/api/v1/projects/{code}/qc/inspections/{id}/repairs` | POST |
| QC | `/api/v1/projects/{code}/qc/inspections/{id}:result` | POST |
| QC | `/api/v1/projects/{code}/qc/inspections:import` | POST |
| QC | `/api/v1/projects/{code}/qc/inspections:record` | POST |
| QC | `/api/v1/projects/{code}/qc/jobs` | POST |
| QC | `/api/v1/projects/{code}/qc/jobs/{id}:approve` | POST |
| QC | `/api/v1/projects/{code}/qc/repairs/{id}:qualification` | POST |
| Tasks | `/api/v1/tasks` | POST |
| Tasks | `/api/v1/tasks/{id}` | DELETE, PATCH |
| Tasks | `/api/v1/tasks/{id}:done` | POST |
| Tasks | `/api/v1/tasks/{id}:folder` | POST |
| Users | `/api/v1/users` | POST |
| Users | `/api/v1/users/{id}` | PATCH |
| Users | `/api/v1/users/{id}/password` | POST |
| WPS | `/api/v1/projects/{code}/wps` | POST |
| WPS | `/api/v1/projects/{code}/wps-review:resolve` | POST |
| WPS | `/api/v1/projects/{code}/wps:import` | POST |
| WPS | `/api/v1/wps/files/{id}` | DELETE |
| WPS | `/api/v1/wps/revisions/{id}` | DELETE, PATCH |
| WPS | `/api/v1/wps/revisions/{id}/files` | POST |
| WPS | `/api/v1/wps/revisions/{id}:approve` | POST |
| WPS | `/api/v1/wps/revisions/{id}:obsolete` | POST |
| WPS | `/api/v1/wps/{id}` | DELETE, PATCH |
| WPS | `/api/v1/wps/{id}/revisions` | POST |
| Workforce | `/api/v1/certificates/{id}` | DELETE, PATCH |
| Workforce | `/api/v1/certificates:import` | POST |
| Workforce | `/api/v1/welders` | POST |
| Workforce | `/api/v1/welders/{id}` | DELETE, PATCH |
| Workforce | `/api/v1/welders/{id}/availability` | POST |
| Workforce | `/api/v1/welders/{id}/availability/{blockId}` | DELETE, PATCH |
| Workforce | `/api/v1/welders/{id}/certificates` | POST |
| Workforce | `/api/v1/welders/{id}/employment` | POST |
| Workforce | `/api/v1/welders/{id}/employment/{periodId}` | DELETE, PATCH |
| Workforce | `/api/v1/welders/{id}/training` | POST |
| Workforce | `/api/v1/welders/{id}/training/{trainingId}` | DELETE, PATCH |

Tổng khi bật ghi **112 path / 150 operation**, bao gồm các route hệ thống.

<!-- wms-openapi:end -->

## 7. Phụ lục quyết định

### 7.1 Quyết định thiết kế

Các quyết định về tính năng chưa có trong §6 chỉ mô tả thiết kế dự kiến.

| # | Quyết định | Lý do |
|---|---|---|
| **D1** | Lệch version trả `409 conflict`. Key dùng sai trả `409 idempotency_key_reuse`. Vi phạm nghiệp vụ trả 422 | Chỉ mở xử lý xung đột phiên bản khi có conflict |
| **D2** | `version` nằm trong **body** của `PATCH`/`DELETE`, không phải query string | Body là nơi duy nhất mọi client (kể cả desktop offline) đã gửi được metadata của thao tác; query string dễ bị mất khi app tái tạo URL |
| **D3** | Body của 409 chứa **bản ghi server hiện tại đầy đủ** (`conflict.current`), không chỉ mã lỗi | Client vẽ lại form ngay mà không cần gọi thêm — quan trọng trên mạng yếu |
| **D4** | Danh sách trả `{items, total, page, pageSize}` **bọc trực tiếp**; đọc 1 dòng trả **đối tượng thẳng**; ghi trả **envelope `MutationResult`** | Bám đúng yêu cầu; và envelope ghi bám đúng `MutationResult<T>` để server/client nói chung một ngôn ngữ |
| **D5** | Tách bằng chứng và dữ liệu có version theo §1.2 | Không kiểm tra version trên sự kiện chỉ thêm |
| **D6** | Hành động không phải CRUD dùng **hậu tố `:verb`** (`items:import`, `register:export`, `alerts/{key}:acknowledge`) | Giữ nguyên đường REST cho resource, vẫn cho phép hành động có tham số. Cùng ngôn ngữ với `plan-rebuild §3.2` đã dùng `items:import` |
| **D7** | `Idempotency-Key` là **UUID do client sinh**, lưu 24 giờ; server trả response cũ khi trùng key | Bắt buộc cho desktop gửi lại khi mất mạng (§5.1). UUID chứ không phải timestamp vì nhiều thiết bị có thể gửi cùng lúc |
| **D8** | Import là **all-or-nothing mặc định**, trả về **mọi** lỗi dòng, **không** ghi gì khi có lỗi | Giữ đúng hành vi cũ (một weld map 4 000 dòng lỗi dòng 2 000 không được để lại dự án nửa vời) và plan §3.2 |
| **D9** | `material_allocation` **thay** `material_issue` trong API; `material_item` là bảng gốc | `plan-platform-v2 §2.4` đã tách vật tư thành 2 bảng có vòng đời riêng. `material_issue` cũ là bảng tương đương cấp phối — xem §7.2 Q6 |
| **D10** | Blob **content-addressed** + upload **chunk 4 MB** có resume | Bắt buộc cho C2/C3 (plan §3.4). `sha256` làm khoá cache bất biến (§5.2) và tự dedupe |
| **D11** | Cảnh báo **do server gửi** (Web Push), `GET /alerts` chỉ là fallback poll | App cũ có timer cục bộ — không phù hợp server-first. "Không có timer cục bộ" là điểm khác biệt cần nêu rõ cho team |
| **D12** | Mẫu Excel nằm **trên server** (`register_template` JSONB trên `project`); server parse, server điền, browser chỉ tải về | Plan §3.3: "mẫu chuyển lên server, 1 bản/dự án"; Wave 3: "mẫu nằm trên server, export trả file về máy". Với 30 người dùng, 1 template/dự án tốt hơn 1 template/máy |
| **D13** | `milestone` **chỉ GET**; mọi lệnh ghi trả `405` | Plan §3.2: "Server-only, không mở API ghi cho client — số tiền không thể bị ghi từ máy cũ" |
| **D14** | Certificate `status` **tính lúc đọc** (server), client **không** được ghi | `CertRules.TryComputeStatus` đã định nghĩa thứ tự ưu tiên; ghi tay sẽ tạo 2 nguồn sự thật |
| **D15** | Luồng cũ dựa trên item đã ngừng dùng | Xem §3.2b và §3.3b |
| **D16** | `GET /api/v1/blobs/{sha256}` có `Cache-Control: immutable`; cache client bị xoá khi server báo 404 hoặc khi logout | Không có endpoint xoá blob ⇒ file có thể bị dọn ngoài ý muốn; phải có đường gỡ cache |
| **D17** | Pipeline neo vào khóa tự nhiên của weld map theo dự án, bản vẽ và số mối | ID của `weld_map_row` có thể đổi khi nhập lô mới |
| **D18** | Trạng thái pipeline **suy dẫn, không lưu**: bước hiện tại = bước đầu tiên chưa đạt, tính mỗi lần đọc bằng `wms_core::derive_flow` | Lưu trạng thái là giữ hai sự thật (sự kiện + trạng thái) phải tự đồng bộ mãi. Suy dẫn còn cho phép mở lại bước đã đạt (ghi Failed vào bước đó) mà không cần logic "rollback" |
| **D19** | Bản gán ở 0008 và 0023. Quyền đọc là `production.view`, ghi theo D24 | Các thao tác bàn giao có quyền riêng |
| **D20** | Báo cáo tiến độ xuất **3 định dạng xlsx/pdf/docx** tại `GET …:export` (mẫu `GET /welders:export`), không đi qua blob store | Blob store (W2-13) chưa dựng; báo cáo là file dùng một lần, tải về là xong. Nội dung gom MỘT chỗ (`JointProductionReportBuilder`) để 3 format không lệch nhau; chữ trong báo cáo là tiếng Việt vì khách đọc |
| **D21** | Dashboard dự án (05/11/2026) **suy dẫn khi đọc**, không có bảng tổng hợp; phần cảnh báo chứng chỉ/task là **toàn công ty** và UI phải ghi rõ | Cùng lý do D18: một bảng tổng hợp là sự thật thứ hai phải đồng bộ với mọi write. `certificate` và `task` không có `project_id`, nên gán số của chúng cho dự án sẽ là bịa ra một liên kết schema không có. Dashboard dùng chung `JointProductionMapping` với màn Production để hai nơi không thể lệch |
| **D22** | QC vertical slice (25/11/2026) là **evidence layer append-only theo natural key weld map**, không phải trạng thái pipeline thứ hai; chưa phải toàn bộ QC plan | `weld_map_row.id` đổi khi import lại, nên hồ sơ QC phải sống theo `(project_id, weld_map_drawing_no, joint_no)`. Request/result/defect/repair/hold là fact; chỉ hai link suy dẫn `result_inspection_id`/`reexam_inspection_id` chuyển `NULL → fact id` trong transaction ghi. Summary suy dẫn bằng `InspectionLifecycleRules`; QC không tự ghi `joint_stage_event`. Maker-checker chặn người đặt hold tự release nó. Idempotency áp dụng cả bảy write và ràng buộc user-scope từ 0010. Chỉ ghi nhận API/lifecycle; UI, import/export, qualification-range gate và job approval vẫn chưa làm |
| **D23** | [wms-server](../rust/wms-server/src/config.rs) bật ghi mặc định. Đặt `WMS_ENABLE_WRITES=false\|0\|no` để bảo trì | Router và OpenAPI cùng bỏ các route ghi nghiệp vụ. Tắt ghi export_log |
| **D24** | Bàn giao hai phe (02/12/2026): `joint_stage_event.status` thêm `Submitted`; `:record` chọn quyền theo status; pipeline 7 bước (thêm `DimensionAfterWelding`); REJ về bước trước, riêng Visual giữ Visual; `:submit-batch` cho lô | Một người ghi không còn là "QC nghiệm thu": Construction gửi, QC chấm, mỗi nửa một quyền. Bước hiện tại vẫn suy dẫn, không lưu. `Dimension` giữ mã lưu để không phá 18 dòng cũ và file import; nhãn hiển thị mới là "Dim Before Welding". `production.edit` thành reserved, thay bằng `production.submit` + `production.judge` |
| **D25** | Sổ tổng hợp chỉ đọc (02/12/2026): `GET …/weld-summary` suy dẫn từ CÙNG ledger pipeline + bảng QC (4 query cho toàn dự án, không query theo dòng); desktop có 3 mục nav Weld Map / Weld Production Control / Weld Summary, màn QC chi tiết mở từ board | Không lưu trạng thái thứ hai. Mọi ghi pipeline/QC phải invalidate prefix `weld-summary` — nếu sót, sổ tổng hợp phục vụ dữ liệu cũ vô thời hạn |
| **D26** | Request NDT (02/12/2026): `qc_ndt_request` là header + các `qc_inspection` Pending; xuất workbook đúng shape import QC để nhà thầu điền rồi import lại; `:apply` mới ghi verdict NDT. Thêm method PAUT (weld map có PAUTPercent) vào catalogue + CHECK DB | Không lưu kết quả trên header — một sự thật là `qc_inspection_result`. Một file đi hai chiều (xuất/nhập) nên không có định dạng thứ hai. REJ ở NDT vẫn xử lý qua QC repair, không tạo bước pipeline mới |
| **D27** | QC Data Control (02/12/2026, chỉnh 05/12/2026): `GET /data-control` trả 104 cột theo catalogue code; `PATCH /data-control/rows` **chỉ** sửa metadata weld map + report document (`report_no/date/notes`); 6 cột request Fit-up/Visual và 3 cột header NDT bị đóng băng; QC result append-only qua dialog; thêm `MTAG`, `report_document` + link, cột weld map cho Location/Weld Position/... | Column catalogue là hợp đồng với file khách, test đòi đủ 104/36 header. Không lưu bảng summary; Status/Error/Modified/Technician suy dẫn. Data Control dùng chung read model với Weld Summary |
| **D28** | Ba sổ workbook QC (03/12/2026, chỉnh 05/12/2026): `GET /qc-grid/{kind}` trả 21/31/23/36 cột đúng tên file Excel; bốn cột nhận dạng (có `Joint No.`) đóng băng; **toàn bộ bốn sổ chỉ đọc** — không còn cột nào được PATCH từ lưới; Weld Summary có thêm chế độ grid cạnh board | Không tạo bảng/report mới cho ba workbook — mọi giá trị đều chiếu từ read model chung của Data Control. Mỗi grid mới phải có nhánh invalidate riêng trong `wms_sync::cache_keys`, nếu không desktop sẽ hiện dữ liệu cũ. |

| **D29** | NDT Report (03/12/2026): tab **NDT Report** là sổ 23 cột per-joint; double-click mở dialog 6 method (UT/PAUT/RT/MT/PT/MTAG); nhập report no/date/result/technician/standard/clause/defects; workflow queue/export/apply/import chuyển vào drawer **NDT Requests**; một report ghi qua `POST /qc/inspections:record` | Tách "điều phối request" khỏi "nhập báo cáo" — hai công việc khác nhau. Không thêm bảng NDT: dùng `qc_inspection`/`qc_inspection_result`; mỗi method một report, không gộp 6 method vào một số báo cáo. Report trùng số cùng joint/method là replay, khác joint/method là 422. |
| **D30** | Đóng băng cột request/header (05/12/2026): 6 ô `fitUpRequestNo/Date/Remark`, `visualRequestNo/Date/Remark` và 3 ô `ndtRequestNo/Date/Remark` bị từ chối với `422 validation_failed` (fieldErrors); `PATCH /data-control/rows` không còn ghi `qc_inspection` hay `qc_ndt_request`; desktop không đánh dấu các ô này editable | `qc_inspection` là evidence append-only (trigger DB chặn mọi UPDATE), còn header NDT là tài nguyên dùng chung cho mọi joint trong request — sửa từ một dòng lưới phải đổi tất cả; sửa request qua màn Request NDT, sửa request QC qua endpoint amend mới |
| **D31** | Chuẩn hoá joint/requirement (05/12/2026): `joint` + `spool` canonical (0026/0039), `joint_ndt_requirement` numeric là **nguồn số duy nhất** với trigger `0039` đồng bộ mọi writer (`'1'` = 100%, ô mơ hồ `needs_review`), `inspector_user_id` FK theo tài khoản thao tác (0028 + ghi), amend 2 bước maker-checker (0029/0038), `qc_inspection.attempt_no` (0034), `GET /qc/orphan-joints` | Không còn parser phần trăm thứ hai trong service: Data Control, QC summary, NDT request và Weld Summary đều đọc cùng phép chiếu số qua `wms_core::quality::required_methods` (LAM closes on UT). Trigger thay vì service sync vì fixture SQL/import đều phải giữ bất biến. Inspector free-text của file nhà thầu bị bỏ qua + warning: người nhập là inspector của hồ sơ. Orphan chỉ đọc để người quyết, không tạo joint giả |
| **D32** | `LAM` = UT lamination check (05/12/2026): `inspection_method("LAM") = "UT"` (không thêm method NDT thứ 11); khi `%LAM > 0`, `Status` chỉ `Completed` khi có **UT `Accept`** **và** `report_document` kind `Lamination` mang `report_no`, thiếu ⇒ `Error Info` = `Missing lamination report`. Luật nằm trong `wms-core`, dùng chung cho Data Control, QC summary/job approval và Weld Summary | Khách nhận báo cáo lamination riêng dù kỹ thuật là UT, nên yêu cầu phải có 2 nửa: chứng từ thi hành (UT) + deliverable (báo cáo). Gộp LAM thẳng thành UT rồi bỏ qua báo cáo sẽ cho phép `Completed` sớm khi Joint chỉ có UT mối hàn. `laminationRequestNo/Date`, `laminationResult` vẫn chưa có nguồn — chỉ làm khi mở module Lamination (thêm method `LAM` vào catalogue + CHECK DB + UI) |

### 7.2 Các câu hỏi thiết kế trước đây (chỉ tham khảo)

| # | Câu hỏi | Vì sao quan trọng | Gợi ý mặc định đã dùng |
|---|---|---|---|
| **Q1** | `itp_signoff` là append-only (như plan §3.2 liệt kê) hay version-checked? Bảng có `UNIQUE(itp_line_id, item_id)` **và** `status` chuyển `Pending→Passed` — hai điều này không cùng lúc đúng | Quyết định có `PATCH /itp-signoffs/{id}` hay không, và có cần bỏ `UNIQUE` không | Đã chọn **version-checked** (§1.2). Cần xác nhận: nếu giữ append-only thì phải đổi `UNIQUE` thành partial unique theo `superseded_by IS NULL` |
| **Q2** | `hse_event` append-only hay version-checked? Cờ `closed` + `action` điền sau gợi ý có vòng đời | Quyết định có `PATCH /hse-events/{id}` | Đã chọn **version-checked** |
| **Q3** | `hse_event` có cần **trường bắt buộc theo NĐ 84** (pháp luật VN) hay chỉ checklist nội bộ? (plan Q5) | Quyết định shape của body `POST /hse-events` | Đã dùng **checklist nội bộ** theo plan Q5 |
| **Q4** | `milestone` cần **xuất hồ sơ quyết toán (BOQ)** ra file khách? (plan Q4) | Nếu có, cần thêm `reportKey = "boq"` vào `POST /reports/{reportKey}:generate` | Đã để **chưa** có; `reportKey` là chuỗi mở nên thêm sau không phá hợp đồng |
| **Q5** | Tiến độ tính theo **số mối hàn** hay **giá trị hợp đồng**? (plan Q3) | Quyết định ý nghĩa `GET /projects/{code}/progress` và `weightPct` | Đã tách: `progress` = số món; `acceptance/summary` = khối lượng × `weightPct` |
| **Q6** | `material_issue` (bảng cũ) có **bỏ hẳn** hay giữ làm bảng tương thích trong lúc ETL? | Quyết định có endpoint riêng cho `material_issue` không | Đã chọn: **API chỉ phục vụ `material_item` + `material_allocation`**; ETL gộp `material_issue` → `material_allocation` |
| **Q7** | Vật tư có cần **số lượng tồn kho** và cảnh báo thiếu? (plan Q6) | Nếu có, `material_item.qty` thành số tồn biến động ⇒ cần cơ chế trừ kho, khác hẳn "sổ cấp" | Đã chọn: **chỉ truy vết "đã dùng ở đâu"** theo plan Q6 |
| **Q8** | Có cần tích hợp IdP của tổ chức? | Có thể thay đổi cơ chế đăng nhập | Xem §2.1 cho API hiện hành |
| **Q9** | Ngưỡng cảnh báo "sắp hết hạn" = 30 ngày — có cấu hình theo dự án không? | Ảnh hưởng `GET /alerts` | Đã dùng `CertRules.ExpiringSoonDays` = 30, **server** quyết định, client không hard-code |
| **Q10** | Import/xuất có cần mô hình **job bất đồng bộ** (`202` + polling) không? | Một weld map 40 000 dòng có thể vượt timeout của reverse proxy | Đã chọn **đồng bộ**; nếu cần thì thêm `GET /api/v1/jobs/{id}` — đây là **thay đổi hợp đồng**, cần duyệt |
| **Q11** | Có cần endpoint xem lịch sử thay đổi? | Có — `GET /api/v1/audit` (lọc) + `GET /api/v1/audit/{id}` đã mở; bảng tổng §6 | **Đã mở** (đường `/audit`, không phải `/audit-logs`); vẫn giữ nguyên "không mở endpoint GHI cho client" |
| **Q12** | `register_template` / `weld_map_template` là **2 cột JSONB trên `project`** hay **1 bảng `project_template`**? | Quyết định shape của `GET/PUT /projects/{code}/register-template` | Đã chọn **2 cột JSONB** (khớp key `registerTemplate`/`weldMap` của `project.json` cũ) |
| **Q13** | Xoá mềm áp dụng cho **bảng nào**? | Quyết định `DELETE` trả 204 + xoá mềm hay xoá cứng, và có `deletedAt` trong response không | Đã chọn: **xoá mềm cho toàn bộ mô hình B** (plan §3.1), xoá cứng cho mô hình A vì chúng là log append-only |

### 7.3 Thay đổi schema

Theo [quy tắc migration](../db/AGENTS.md). Cập nhật quyết định liên quan ở §7.1 và đo lại §6 sau khi đổi API.
