# WMS — Schema PostgreSQL (Wave 0)

Bản đồ từ schema SQLite của hệ thống cũ sang schema PostgreSQL mới — một database duy nhất.
File DDL: [`migrations/0001_initial.sql`](./migrations/0001_initial.sql).

> Tài liệu này chỉ phủ **schema của server API** (`migrations/`, ledger `schema_migration`).
> Bảng quản trị của panel và wms-manager sống ở [`migrations-admin/`](./migrations-admin/)
> với ledger riêng `admin_schema_migration` (0001 `admin_*`, 0002 manager
> `backup_history`) — mô tả tại [`docs/admin-panel.md`](../docs/admin-panel.md).

**Nguồn** (các file dưới đây thuộc hệ thống cũ, chỉ để tra cứu nguồn gốc — repo này độc lập)

| Nguồn | Vai trò |
|---|---|
| `native/src/WMS.Infrastructure/Storage/SchemaDdl.cs` | `MasterCurrent` (12 bảng công ty), `ProjectCurrentCore` (8), `ProjectItemSpine` (3), `MasterPhase2AvailabilityShapes` |
| `native/src/WMS.Infrastructure/Storage/ProjectQualityDdl.cs` | 5 bảng (drawing, item_drawing, ndt_result, material_issue, punch_item) |
| `native/src/WMS.Infrastructure/Storage/ProjectQacDdl.cs` | 2 bảng (qac_import_batch, qac_source_row) |
| `native/src/WMS.Infrastructure/Storage/ProjectWeldMapDdl.cs` | 1 bảng (weld_map_row, 34 cột sinh từ `Bindings`) |
| `docs/plan-platform-v2-2026-09-29.md` §2.4 | 9 bảng mới |
| `docs/plan-rebuild-wms-platform-2026-10-22.md` §3.1 | Quy tắc dịch (FK thật, `version`, `org_id`, `project_id`, kiểu ngày thật) |
| `docs/api-contract.md` §1.2, §1.5, §4.3, §7.3 | Hai mô hình ghi, xoá mềm, blob content-addressed, 2 bảng hạ tầng |

```bash
# Đường tay (chỉ để kiểm tra nhanh trên một database trống):
psql -1 -d wms -f db/migrations/0001_initial.sql
```

PostgreSQL 15+ (đã kiểm tra cú pháp cho 15/16). Dùng `IF NOT EXISTS` ở mọi
`CREATE TABLE`/`CREATE INDEX` ⇒ **chạy lại được nhiều lần**.

> **Đường thật là migration runner của server** (`WMS.Server` → `MigrationRunner`), và nó
> **tự mở transaction** quanh mỗi file migration. Vì vậy file migration **không** được chứa
> `BEGIN;`/`COMMIT;` của riêng nó — `COMMIT` bên trong sẽ kết thúc transaction của runner và
> làm mất tính nguyên tử. Ở đường `psql` tay, cờ `-1` đóng vai trò đó.

> `CREATE TABLE IF NOT EXISTS` **bỏ qua** bảng đã tồn tại — nó không sửa shape. Đổi shape của bảng
> đã có là **migration riêng** (`0002_…`), không phải sửa file `0001`.

---

## 1. Quy mô & đối chiếu số bảng

| | Số bảng |
|---|---|
| Schema cũ `welders.db` (cấp công ty) | 12 |
| Schema cũ `project.db` (cấp dự án) | 19 |
| **Tổng schema cũ** | **31** |
| Bảng mới (§2.4) | 9 |
| **Bảng nghiệp vụ** | **37** |
| Bảng tra cứu: `app_user`, `org`, `project` | 3 |
| Bảng hạ tầng (api-contract §7.3): `idempotency_record`, `push_subscription` | 2 |
| Bảng hạ tầng (migration `0002_auth.sql`): `auth_session`, `project_access` | 2 |
| **Tổng schema** | **46** |

**46 là con số hiện tại.** 42 bảng đầu là con số **đã được xác nhận** (đối chiếu tự động với 4
file DDL cũ); 4 bảng hạ tầng của các migration sau đó không thuộc đối chiếu đó vì chúng
không dịch từ hệ cũ. Đối chiếu đầy đủ:

| Bước | Bảng |
|---|---|
| Schema cũ (12 + 19) | 31 |
| − `continuity` (quy tắc 12: bảng di sản, không có reader/writer production) | −1 → 30 |
| − `audit_log` project (quy tắc 16: gộp master + project thành **một** bảng) | −1 → 29 |
| − `app_user` (quy tắc 7: chuyển từ "bảng nghiệp vụ" sang "bảng tra cứu", vẫn tồn tại) | −1 → 28 |
| + 9 bảng mới | +9 → **37 bảng nghiệp vụ** |
| + `app_user`, `org`, `project` (bảng tra cứu) | +3 → 40 |
| + `idempotency_record`, `push_subscription` (bảng hạ tầng) | +2 → 42 bảng |
| + `auth_session`, `project_access` (bảng hạ tầng, migration `0002_auth.sql`) | +2 → **44 bảng** |
| + `blob`, `blob_upload` (bảng hạ tầng, migration `0003_blob.sql`) | +2 → **46 bảng** |

**Số liệu đếm được trong `0001_initial.sql`:** 42 `CREATE TABLE` · 92 `CREATE INDEX` (28 `UNIQUE`) ·
194 ràng buộc FK (192 khai báo trong `CREATE TABLE` + 2 gắn bằng `DO` block) · 34 `CHECK` ·
41 khoá chính `GENERATED ALWAYS AS IDENTITY` (+ 1 khoá tự nhiên `idempotency_record`) ·
27 cột `citext` · 11 cột `JSONB` · 750 cột · 25 cột `deleted_at` · 14 cột `org_id` ·
1.403 dòng.

**Số liệu đếm được trong `0002_auth.sql`:** 2 `CREATE TABLE` · 6 `CREATE INDEX` (2 `UNIQUE`) ·
8 ràng buộc FK · 2 khoá chính (1 `GENERATED ALWAYS AS IDENTITY` + 1 khoá tự nhiên
`(user_id, project_id)`) · 2 cột `org_id` · 0 cột `deleted_at`.

---

## 2. Hai mô hình ghi (api-contract §1.2) — trục của schema

`version` chỉ có ý nghĩa ở nơi dòng **được sửa**. Vì vậy schema chia hai mô hình, và điều này
quyết định cả cột lẫn index.

### Mô hình A — append-only (13 bảng)

Chỉ `POST`. Sửa một sự kiện đã xảy ra = **thêm dòng mới**. **Không có `version`, không bao giờ 409,
không xoá mềm.**

`weld_event` · `ndt_result` · `quality_event` · `item_activity` · `export_log` ·
`qac_import_batch` · `qac_source_row` · `weld_map_row` ·
`audit_log` · `notification_history` (log) · `material_issue` (chỉ ETL ghi — api-contract Q6) ·
`wps_file` (metadata file bất biến sau upload) · `milestone` (API chỉ GET — D13)

### Mô hình B — version-checked (25 bảng)

Mọi lệnh ghi mang `version`; lệch ⇒ **409**. Xoá là **xoá mềm** (`deleted_at`/`deleted_by`).

`welder` · `certificate` · `assignment` · `register_entry` · `supplier` · `welder_employment` ·
`availability_block` · `training_record` · `attachment` · `item` · `drawing` · `item_drawing` ·
`material_item` · `material_allocation` · `permit` · `toolbox_talk` · `hse_event` ·
`itp_document` · `itp_line` · `itp_signoff` · `task` · `project` · `punch_item` ·
`wps_document` · `wps_revision`

Hai ngoại lệ đã được api-contract §7.2 chốt và **được phản ánh đúng** trong schema:
`itp_signoff` (có `UNIQUE(itp_line_id, item_id)` **và** `status` đi `Pending→Passed`) và
`hse_event` (cờ `closed` + `action` điền sau) **không thể vừa append-only vừa giữ ràng buộc
hiện có** ⇒ cả hai là mô hình B, có `version`.

### Bảng tra cứu (3) và bảng hạ tầng (4)

- `org` — gốc phân tầng tổ chức. **Không** mang `org_id` (nó là gốc), nhưng mang
  `created_by`/`updated_by` trỏ tới `app_user` (xem vòng lặp FK ở §7 #21).
- `app_user` — định danh đăng nhập; **có `org_id`** (một tài khoản thuộc một tổ chức).
- `project` — gốc phân tầng dự án; **có `org_id`** (một dự án thuộc một tổ chức) + mô hình B.
- `idempotency_record`, `push_subscription` — **bảng hạ tầng**: có `org_id`, `created_at`,
  `created_by`; **không** có `version`, không có `updated_at`/`updated_by` (một bản ghi idempotency
  là bất biến; một subscription chỉ có `last_used_at`/`last_success_at`).
- `auth_session`, `project_access` — **bảng hạ tầng** (migration `0002_auth.sql`): không thuộc mô
  hình A/B của api-contract §1.2, **không xoá mềm**, **không sinh 409**. Cột `version` trên chúng
  là bộ đếm sửa đổi của bản ghi, **không phải** cơ chế xung đột của mô hình B — không endpoint nào
  trong api-contract mang nó.

### Thứ tự tạo bảng

`org` → `app_user` → `project` → 4 bảng hạ tầng → 10 bảng cấp công ty → 27 bảng cấp dự án.
Mọi FK đều trỏ tới bảng đã tồn tại (kiểm tự động, §13).

---

## 3. Bảng ánh xạ cũ → mới

### 3.1. Bảng cấp công ty (từ `welders.db`) — thêm `org_id`

| Bảng cũ | Bảng mới | Mô hình | Cột thêm | Ghi chú |
|---|---|---|---|---|
| `welder` | `welder` | B | `org_id` + chung + xoá mềm | `name` → `citext` |
| `supplier` | `supplier` | B | `org_id` + chung + xoá mềm | `name`, `code` → `citext` |
| `certificate` | `certificate` | B | `org_id` + chung + xoá mềm | `issuer_cert_no` → `citext` |
| `attachment` | `attachment` | B | `org_id` + chung + xoá mềm | + `blob_sha256` (api-contract §4.3) |
| `welder_employment` | `welder_employment` | B | `org_id` + chung + xoá mềm | `ON DELETE CASCADE`/`SET NULL` giữ nguyên |
| `availability_block` | `availability_block` | B | `org_id` + chung + xoá mềm | + cột `status` (biến thể D04) |
| `training_record` | `training_record` | B | `org_id` + chung + xoá mềm | |
| `task` | `task` | B | `org_id` + chung + xoá mềm | |
| `notification_history` | `notification_history` | A | `org_id`, `sent_by` + chung | giữ nguyên `welder_id`/`cert_id`/`task_id` |
| `audit_log` | `audit_log` | A | `org_id`, `project_id` (NULL), `actor_id` + chung | **gộp** với bảng audit cấp dự án |
| `continuity` | — | — | — | **BỎ** (quy tắc 12) |
| `app_user` | `app_user` (tra cứu) | — | `org_id`, `created_by`, `updated_at`, `updated_by`, `version` | `username` → `citext`, `is_active` → `BOOLEAN`, `password_hash` → nullable, + `windows_sid`/`upn`/`oidc_subject` |

### 3.2. Bảng cấp dự án (từ `project.db`) — thêm `project_id`

| Bảng cũ | Bảng mới | Mô hình | Ghi chú |
|---|---|---|---|
| `assignment` | `assignment` | B | `welder_id` **có FK thật**; `UNIQUE` → `(project_id, welder_id)` |
| `register_entry` | `register_entry` | B | `cert_id` **có FK thật** |
| `export_log` | `export_log` | A | thêm `project_id` |
| `quality_event` | `quality_event` | A | `welder_id` **có FK thật**; `UNIQUE` mở rộng `project_id` |
| `audit_log` | `audit_log` | A | **gộp** vào bảng cấp công ty, `project_id` NULL = sự kiện cấp công ty |
| `wps_document` | `wps_document` | B | `wps_no` → `citext` |
| `wps_revision` | `wps_revision` | B | `revision`, `discipline`, `process` → `citext` |
| `wps_file` | `wps_file` | A | partial unique "1 PrimaryPdf" giữ nguyên; `sha256` đã là định danh blob |
| `item` | `item` | B | `code`, `system_ref` → `citext`; `qty_planned` → `NUMERIC` |
| `item_activity` | `item_activity` | A | **`actor_id` → `actor_welder_id` (FK thật tới `welder`)** — xem §7 #19 |
| `weld_event` | `weld_event` | A | `cert_id` **có FK thật**; `qty`/`preheat_c` → `NUMERIC` |
| `drawing` | `drawing` | B | `number`, `revision` → `citext`; + `file_blob_sha256` |
| `item_drawing` | `item_drawing` | B | |
| `ndt_result` | `ndt_result` | A | `cyclic_loading` → `BOOLEAN`; 4 cột đo → `NUMERIC` |
| `material_issue` | `material_issue` | A | `supplier_id` **có FK thật**; `heat_number`/`material_spec`/`grade` → `citext` |
| `punch_item` | `punch_item` | B | partial unique "1 punch / 1 lần kiểm tra" giữ nguyên |
| `qac_import_batch` | `qac_import_batch` | A | |
| `qac_source_row` | `qac_source_row` | A | `fields_json` → `JSONB` |
| `weld_map_row` | `weld_map_row` | A | giữ đủ 34 cột từ `Bindings`; `extra_json` → `JSONB`; **unique đổi** (§6 #13); `batch_id` → NOT NULL (§7 #22) |

### 3.3. 9 bảng mới (§2.4) — đều `project_id NOT NULL REFERENCES project(id)`

| Bảng | Mô hình | Cột chính |
|---|---|---|
| `material_item` | B | `heat_no` (unique theo dự án), `mtc_no`, `supplier_id` → FK `supplier`, + `mtc_blob_sha256` |
| `material_allocation` | B | `material_id` → `material_item`, `item_id` → `item` |
| `permit` | B | `permit_no` (unique theo dự án), `kind`, `status` |
| `toolbox_talk` | B | `topic`, `talk_date`, `attendees` |
| `hse_event` | B | `event_date`, `kind`, `closed` → `BOOLEAN` |
| `itp_document` | B | `code`, `rev`, `status`, `folder_rel` — **có `project_id`** (plan-rebuild §3.1) |
| `itp_line` | B | `itp_id` → `itp_document`, `item_no`, `stage` |
| `itp_signoff` | B | `itp_line_id` → `itp_line`, `item_id` → `item`, + `evidence_blob_sha256` |
| `milestone` | A | `target_date`, `weight_pct`/`amount`/`paid_amount` → `NUMERIC` |

### 3.4. Bảng tra cứu (3) và bảng hạ tầng (4) — mới hoàn toàn

| Bảng | Vai trò |
|---|---|
| `app_user` | danh tính đăng nhập + map Windows/OIDC (thay "app_user cục bộ" của app cũ); **thuộc 1 org** |
| `org` | gốc phân tầng tổ chức |
| `project` | gốc phân tầng dự án + 5 khối JSONB cấu hình; **thuộc 1 org** |
| `idempotency_record` | làm cho header `Idempotency-Key` idempotent được (api-contract §1.7) |
| `push_subscription` | endpoint Web Push (VAPID) của từng thiết bị (§4.4, D11) |
| `auth_session` | phiên đăng nhập đang sống; **chỉ lưu hash token**, không lưu token gốc (migration `0002_auth.sql`) |
| `project_access` | ai được thấy dự án nào; phạm vi **đọc**, khác 4 verb phá huỷ của `AccessRules` |

---

## 4. Cột đã bỏ / đã đổi tên

| Mất đi | Ở đâu | Vì sao |
|---|---|---|
| `continuity` (cả bảng, 5 cột) | `welders.db` | Bảng di sản: **không có reader/writer production**. Dữ liệu "lần hàn gần nhất" thực tế nằm ở `weld_event` + `quality_event`. Mang sang chỉ tạo ra một bảng phải migrate mà không ai dùng. |
| `native_operation`, `native_migration` | journal 2 tầng SQLite | Hệ mới **một database, một transaction thật** ⇒ không cần journal ghi thao tác/migration. `plan-rebuild` §2 đã loại `WorkspaceWriteCoordinator (mutex + journal)`. |
| `certificate.discipline` CHECK `(Piping, Structure)` | shape cũ nhất | CHECK này **đã bị gỡ khỏi `MasterCurrent`** từ lâu — `certificate.discipline` ở shape hiện hành là `TEXT NOT NULL` trần. **Không tái tạo lại**: thêm lại sẽ chặn dữ liệu hợp lệ (discipline khác) mà hệ cũ vẫn cho phép. |
| `welder` CHECK `UNIQUE(name)` | shape cũ nhất | Shape hiện hành chỉ có index thường `idx_welder_name` — 2 thộ trùng tên là hợp lệ. **Không siết lại thành unique.** |
| `version` (13 bảng mô hình A) | — | api-contract §1.2: mô hình A "**không có version**, không bao giờ 409". Cột thừa trên bảng chỉ-ghi sẽ khiến client tưởng có cơ chế xung đột ở nơi không có. |
| **`item_activity.actor_id` → `actor_welder_id`** | `item_activity` | **Đổi tên có chủ đích.** Cột cũ ghi bằng `SELECT welder_id FROM assignment WHERE id = @asg` (`ItemService.RecordWeld`) ⇒ là **THỢ HÀN** thực hiện công việc, không phải tài khoản đăng nhập. Tên `actor_id` đọc không ra là thợ hay user ⇒ đặt lại thành `actor_welder_id` và nay **có FK thật** tới `welder(id)` (cùng DB ⇒ FK được). *(`audit_log.actor_id` là cột khác, giữ nguyên — đó là user đã thao tác.)* |

> **Đã kiểm bằng máy**: diff tự động giữa DDL cũ (parse trực tiếp từ 4 file C#) và `0001_initial.sql`
> cho kết quả **không có cột nào của bảng nào bị mất**, ngoại trừ `continuity` và cột
> `item_activity.actor_id` (đổi tên thành `actor_welder_id`).

## 5. Cột đã thêm

| Cột | Bảng nào | Vì sao |
|---|---|---|
| `created_at TIMESTAMPTZ NOT NULL DEFAULT now()` | tất cả 44 bảng | Mốc thời gian tạo, so sánh được giữa các máy (SQLite lưu UTC dạng chuỗi) |
| `created_by BIGINT REFERENCES app_user(id)` | 43 bảng (trừ `auth_session`) | Ai tạo — bắt buộc khi multi-user. `auth_session` không có cột này vì người tạo phiên chính là `user_id` — không có ai khác để ghi |
| `updated_at TIMESTAMPTZ NOT NULL DEFAULT now()` | 42 bảng (trừ `idempotency_record`, `push_subscription`) | ~10 bảng cốt lõi của hệ cũ **không có** cột này |
| `updated_by BIGINT REFERENCES app_user(id)` | 42 bảng (trừ `idempotency_record`, `push_subscription`) | Ai sửa lần cuối |
| `version INTEGER NOT NULL DEFAULT 1` | 25 bảng mô hình B + `app_user` + `org` (+ 2 bảng hạ tầng `auth_session`, `project_access`, **không sinh 409**) | **Cơ chế xung đột duy nhất**: `UPDATE … WHERE id=? AND version=?` ⇒ 0 dòng ⇒ HTTP 409 |
| `deleted_at TIMESTAMPTZ` + `deleted_by BIGINT` | 25 bảng mô hình B | Xoá mềm (api-contract Q13) + bộ lọc `includeDeleted` (§1.5) |
| `org_id BIGINT NOT NULL REFERENCES org(id)` | 14 bảng: 10 cấp công ty + `app_user` + `project` + 2 hạ tầng | **Ranh giới dữ liệu duy nhất.** Không có nó thì không truy vấn được "dữ liệu của tổ chức X" cho cả bảng công ty lẫn bảng dự án, và không phân quyền được. |
| `project_id BIGINT NOT NULL REFERENCES project(id)` | 27 bảng cấp dự án | 2 tầng SQLite là hiện tượng phía desktop, không phải nhu cầu nghiệp vụ |
| `project_id BIGINT NULL REFERENCES project(id)` | `audit_log` | Bảng gộp: NULL = sự kiện cấp công ty, NOT NULL = sự kiện trong dự án |
| `actor_id BIGINT REFERENCES app_user(id)` | `audit_log` | Hệ cũ chỉ ghi *cái gì*, không ghi *ai*. Multi-user thì "ai" là bắt buộc. |
| `sent_by BIGINT REFERENCES app_user(id)` | `notification_history` | Hệ mới có server gửi thông báo ⇒ phải biết ai gửi |
| `blob_sha256` (attachment), `file_blob_sha256` (drawing), `mtc_blob_sha256` (material_item), `evidence_blob_sha256` (itp_signoff) | 4 bảng | Blob content-addressed (api-contract §4.3, D10). `wps_file.sha256` đã có sẵn. Cột `*_rel` cũ **giữ nguyên** (file cũ vẫn nằm trong cây thư mục dự án). |
| `windows_sid`, `upn`, `oidc_subject` | `app_user` | Map identity Windows/OIDC (api-contract §7.3) |
| `access_token_hash`, `refresh_token_hash` | `auth_session` | **Chỉ lưu HASH, không lưu token gốc.** Token đi trong header `Authorization` và trong query string khi tải file ⇒ nó nằm trong log proxy, log web server. DB bị lấy thì chỉ có hash — mà hash không dùng để đăng nhập được. Luật: `SessionRules.HashToken` / `TokenMatches` |
| `issued_at`, `access_expires_at`, `refresh_expires_at`, `last_used_at`, `revoked_at`, `revoked_reason`, `device_label` | `auth_session` | Vòng đời phiên: access 30 phút, refresh 30 ngày. `revoked_reason` là từ vựng của `SessionRules.RevocationReasons` — xoay token ghi `'Rotated'`, và một dòng đã xoay mà lại hiện ra ⇒ dấu hiệu dùng lại token ⇒ thu hồi toàn bộ phiên của user đó |
| `project_id` (cùng `user_id` làm khoá chính) | `project_access` | PRIMARY KEY `(user_id, project_id)` — cấp một lần là một dòng, cấp lại là UPDATE chứ không phải dòng thứ hai |
| `user_id`, `scope`, `method`, `path`, `request_hash`, `response_status`, `response_body`, `expires_at` | `idempotency_record` | api-contract §1.7 + D7 |
| `user_id`, `device_id`, `endpoint`, `p256dh`, `auth`, `last_used_at`, `last_success_at` | `push_subscription` | api-contract §4.4, D11 |
| `cert_no_prefix`, `cert_no_width`, `id_prefix`, `id_width`, `client`, `location`, `site` | `project` | Nội dung `project.json` cũ nay nằm trong DB thay vì file rời |
| `qac_settings`, `form_templates`, `weld_map`, `register_template`, `branding` (JSONB) | `project` | 5 khối cấu hình của `project.json` + `branding.json` |

---

## 6. Dịch ràng buộc — 13 ví dụ cụ thể

### (1) Partial unique index: mỗi WPS chỉ có đúng 1 revision `Approved`

SQLite:
```sql
CREATE UNIQUE INDEX idx_wps_revision_approved ON wps_revision(wps_document_id) WHERE status = 'Approved';
```
Postgres (giữ **nguyên** tên index và điều kiện `WHERE`; thêm `deleted_at IS NULL` vì mô hình B
có xoá mềm):
```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_revision_approved
    ON wps_revision (wps_document_id) WHERE status = 'Approved' AND deleted_at IS NULL;
```
Postgres hỗ trợ partial index giống hệt SQLite ⇒ **không** cần viết thành trigger.

### (2) Partial unique index: mỗi revision có đúng 1 `PrimaryPdf`

```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_file_primary
    ON wps_file (wps_revision_id) WHERE kind = 'PrimaryPdf';
```
`Supporting` vẫn được phép nhiều file; chỉ `PrimaryPdf` bị giới hạn 1.

### (3) Partial unique index: một số báo cáo = một lần kiểm tra

Cũ: `ON ndt_result(report_no) WHERE report_no IS NOT NULL AND report_no <> ''`
Mới (thêm `project_id` vì hệ cũ giới hạn trong phạm vi project.db):
```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_ndt_report_no
    ON ndt_result (project_id, report_no) WHERE report_no IS NOT NULL AND report_no <> '';
```

### (4) Partial unique index: một lần kiểm tra sinh ra nhiều nhất 1 punch item

```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_punch_ndt
    ON punch_item (ndt_result_id) WHERE deleted_at IS NULL AND ndt_result_id IS NOT NULL;
```

### (5) Partial unique index: mã tự nhập rỗng không được chiếm "ô" duy nhất

```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_supplier_code
    ON supplier (code) WHERE deleted_at IS NULL AND code IS NOT NULL AND code <> '';
CREATE UNIQUE INDEX IF NOT EXISTS idx_welder_idnumber
    ON welder (id_number) WHERE deleted_at IS NULL AND id_number IS NOT NULL AND id_number <> '';
```
`NULL` và `''` = "chưa nhập" ⇒ nhiều dòng cùng rỗng vẫn hợp lệ, đúng như hệ cũ.

### (6) `UNIQUE` theo phạm vi dự án — thay đổi **ngữ nghĩa** quan trọng nhất

Cũ (trong `project.db`, tức mặc định là "trong 1 dự án"):
```sql
CREATE TABLE assignment (... UNIQUE(welder_id));
```
Nếu giữ nguyên trong DB gộp ⇒ **một thợ chỉ được điều cho MỘT dự án trong cả hệ thống** — đúng
cái sai do gộp 2 tầng. Mới:
```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_assignment_welder
    ON assignment (project_id, welder_id) WHERE deleted_at IS NULL;
```
Áp dụng cùng nguyên tắc cho: `quality_event`, `item` (`idx_item_code`), `drawing`
(`idx_drawing_number_rev`), `ndt_result` (`idx_ndt_report_no`), `material_item`
(`idx_material_item_heat`), `permit` (`idx_permit_no`). Các `UNIQUE` đã dựa trên cột
project-scoped thì **giữ nguyên**: `register_entry`, `item_drawing`, `qac_source_row`,
`itp_signoff`, `material_allocation`, `wps_revision`.

### (7) `UNIQUE` của hệ cũ trở thành **partial unique index** khi bảng có xoá mềm

UNIQUE ở cấp bảng trong Postgres **không** thể có điều kiện. Vì vậy 7 ràng buộc UNIQUE của DDL cũ
trên bảng mô hình B được chuyển thành unique index có `WHERE deleted_at IS NULL`:

| DDL cũ (UNIQUE cấp bảng) | Mới |
|---|---|
| `availability_block UNIQUE(welder_id, start_date, end_date, kind)` | `idx_availability_block_unique` |
| `training_record UNIQUE(welder_id, training_type, completed_date)` | `idx_training_record_unique` |
| `assignment UNIQUE(welder_id)` | `idx_assignment_welder` (thêm `project_id`) |
| `register_entry UNIQUE(assignment_id, cert_id)` | `idx_register_entry_unique` |
| `item_drawing UNIQUE(item_id, drawing_id, role)` | `idx_item_drawing_unique` |
| `material_allocation UNIQUE(material_id, item_id)` | `idx_material_allocation_unique` |
| `itp_signoff UNIQUE(itp_line_id, item_id)` | `idx_itp_signoff_unique` |

**Vì sao phải thêm `deleted_at IS NULL`:** nếu không, một dòng đã xoá mềm vẫn **chiếm mã của nó** và
người dùng không tạo lại được dòng cùng mã — tức xoá mềm chỉ đổi tên, không đổi hành vi. Mọi unique
index trên bảng mô hình B trong file này đều đã kiểm tra điều này bằng máy.

### (8) `COLLATE NOCASE` → `citext`

SQLite không có `NOCASE`; Postgres có `citext` — so khớp **không phụ thuộc locale** (giống hệt
`NOCASE` của SQLite, vốn cũng không phụ thuộc locale):
```sql
CREATE EXTENSION IF NOT EXISTS citext;   -- phải chạy TRƯỚC khi khai báo cột citext
...
username citext NOT NULL,   -- app_user
name     citext NOT NULL,   -- welder, supplier
wps_no   citext NOT NULL,   -- wps_document
code     citext NOT NULL,   -- item, project
```
Xem §8 cho danh sách đầy đủ và các cột **cố ý** giữ `TEXT`.

### (9) 5 cột không có FK vì trỏ sang file khác → FK thật

Cũ (comment trong DDL: *"carry no FK because those tables live in a DIFFERENT database"*):
```sql
cert_id INTEGER NOT NULL,          -- register_entry
welder_id INTEGER NOT NULL,        -- assignment, quality_event
```
Mới (cùng một database ⇒ cùng một không gian FK):
```sql
cert_id    BIGINT NOT NULL REFERENCES certificate(id),   -- register_entry, weld_event
welder_id  BIGINT NOT NULL REFERENCES welder(id),        -- assignment, quality_event
supplier_id BIGINT REFERENCES supplier(id),              -- material_issue
```
Cả 5 được kiểm tra tự động trong file; mọi FK đều trỏ tới bảng đã tạo trước.

### (10) `REAL` → `NUMERIC`

`qty_planned`, `qty`, `preheat_c`, `coverage_pct`, `thickness_mm`, `weld_length_mm`,
`defect_length_mm`, `material_item.qty`, `material_allocation.qty`, `milestone.weight_pct`,
`milestone.amount`, `milestone.paid_amount` → `NUMERIC`.
Postgres **có** `REAL` nhưng đó là `float4` — chỉ ~7 chữ số có nghĩa; số khối lượng và nhiệt độ
nhiều phân số cần `NUMERIC` (decimal chính xác) để không sinh lỗi làm tròn khi cộng dồn.

### (11) `CHECK` giữ nguyên tập giá trị, **không** tạo `ENUM` type

```sql
status TEXT NOT NULL DEFAULT 'Draft' CHECK (status IN ('Draft', 'Approved', 'Obsolete'))
```
Giữ nguyên 26 biểu thức `CHECK` của DDL cũ (đã đối chiếu tự động: 26/26 khớp, khác duy nhất là
`certificate.discipline CHECK` thuộc shape cũ đã bị gỡ — xem §4). Không dùng
`CREATE TYPE ... AS ENUM` vì thêm/bớt giá trị trong `ENUM` cần `ALTER TYPE … ADD VALUE` (chậm, khó
rollback) trong khi `CHECK` chỉ cần `ALTER TABLE … DROP CONSTRAINT` rồi thêm lại.

### (12) `ON DELETE` giữ nguyên

`ON DELETE CASCADE` (`welder_employment.welder_id`, `availability_block.welder_id`,
`item_activity.item_id`, `weld_event.item_id`, `item_drawing.*`, `ndt_result.*`, `punch_item.item_id`,
`qac_source_row.batch_id`, `material_allocation.*`, `itp_line.itp_id`, `itp_signoff.*`) và
`ON DELETE SET NULL` (`welder_employment.supplier_id`, `punch_item.ndt_result_id`) giữ **y hệt** hệ cũ.

### (13) `weld_map_row`: bỏ unique cũ, thay bằng unique theo lô import

Cũ (`ProjectWeldMapDdl`):
```sql
CREATE UNIQUE INDEX idx_weld_map_identity ON weld_map_row(weld_map_drawing_no, joint_no);
```
⇒ **một mối hàn chỉ được có 1 dòng trong cả dự án**. Mới:
```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_weld_map_identity
    ON weld_map_row (weld_map_drawing_no, joint_no, batch_id);
```
**Đây là quyết định đã chọn** (xem §7 #14): `weld_map_row` là append-only — mỗi lần import là một
dòng mới theo lô, dòng cũ không bị sửa. Với unique cũ, lô import mới nạp lại **đúng mối hàn đó**
sẽ vi phạm ràng buộc và bị từ chối — tức tính năng "import lại bản Weld Map khách trả về" không
chạy được. Unique nay là: cùng mối hàn trong **cùng lô** là duy nhất; cùng mối hàn ở **lô khác** là
một dòng mới hợp lệ. `batch_id` nay **NOT NULL** (§7 #22) nên ràng buộc này có hiệu lực đầy đủ —
không còn dòng nào "lọt" qua vì `batch_id` NULL.

---

## 7. Các quyết định đã tự chọn (và lý do)

| # | Quyết định | Lý do |
|---|---|---|
| 1 | `org` tạo **trước** `app_user`, `project` tạo sau `app_user` | `app_user.org_id` và `project.org_id` trỏ tới `org` ⇒ `org` phải đứng đầu (S1) |
| 2 | `audit_log` mang **cả** `org_id` (NOT NULL) **và** `project_id` (NULL) | Quy tắc 16 nói "cấp tổ chức, `project_id` NULL = sự kiện cấp công ty" ⇒ cần cả hai |
| 3 | Mọi `UNIQUE`/`INDEX` của bảng cấp dự án được **prefix `project_id`** khi cột dẫn đầu không project-scoped | Truy vấn theo dự án không phải quét toàn bảng; giữ hành vi của hệ cũ (mọi truy vấn nằm trong 1 project.db) |
| 4 | `material_item` đổi tên index `idx_material_heat` → `idx_material_item_heat` | `material_issue` đã chiếm tên `idx_material_heat`; hệ cũ 2 file nên trùng tên được, nay cùng schema thì tên index phải duy nhất toàn schema |
| 5 | `project` dùng `JSONB NOT NULL DEFAULT '{}'` thay vì NULL | Đọc 1 khối cấu hình không cần phân nhánh NULL ở tầng repository |
| 6 | `weldMapRev` nằm trong khối `weld_map` JSONB, **không** thêm cột | Quy tắc 18 liệt kê cột của `project` một cách đóng; `weldMapRev` là khóa trong `Extra` của `project.json` (`WeldMapTemplateService`) |
| 7 | `branding` (nội dung `branding.json` cũ) thành JSONB của `project` | Quy tắc 18 yêu cầu cột này; file cũ nằm trong thư mục dự án, nay dữ liệu cấu hình ở DB |
| 8 | `qac_import_batch.match_basis_batch_id` giữ **không FK** | DDL cũ không có FK; thêm FK có thể làm migration fail nếu dữ liệu cũ có id mồ côi |
| 9 | `app_user.role` giữ `CHECK (role IN ('Admin','Operator'))` | Quy tắc 10 giữ nguyên CHECK; RBAC server (OIDC) sẽ cần vocab lớn hơn — xem §9 |
| 10 | Phân loại **mô hình A / B** theo api-contract §1.2, mở rộng cho 5 bảng chưa được liệt kê: `audit_log`, `notification_history`, `material_issue`, `wps_file`, `milestone` → A | Cả 5 đều là "sự kiện đã xảy ra" hoặc dữ liệu chỉ-đọc ⇒ không có dòng nào được cập nhật ⇒ `version` vô nghĩa. `punch_item`, `wps_document`, `wps_revision` → B (có vòng đời trạng thái) |
| 11 | Thêm `deleted_at`/`deleted_by` cho **toàn bộ mô hình B** và biến UNIQUE thành partial theo `deleted_at IS NULL` | api-contract Q13 ("xoá mềm cho toàn bộ mô hình B") + §1.5 (`includeDeleted`). Không làm vậy thì xoá mềm chỉ đổi tên chứ không đổi hành vi — xem §6 #7 |
| 12 | `idempotency_record` dùng khoá tự nhiên `PRIMARY KEY (org_id, key)` thay vì `key TEXT PRIMARY KEY` | Key do **client** sinh. Khoá toàn cục sẽ cho phép một tổ chức đọc response đã cache của tổ chức khác khi trùng key. api-contract §1.7/§7.3 cũng scope key theo user |
| 13 | `idempotency_record` có cả `scope` (gợi ý của đội) lẫn `method`/`path` (api-contract §1.7) | `scope` = "METHOD path" dùng để gom nhóm; `method`/`path` tách riêng đúng hợp đồng |
| 14 | **Bỏ** unique `(weld_map_drawing_no, joint_no)` của `weld_map_row`, thay bằng `(weld_map_drawing_no, joint_no, batch_id)` | `weld_map_row` append-only theo lô: unique cũ làm tính năng "import lại Weld Map" không chạy được. Xem §6 #13 |
| 15 | Giữ `version` trên `weld_map_row` dù nó là mô hình A | Bảng ghi được có thể sửa tay trong công cụ quản trị; bỏ đi là thay đổi cấu trúc lớn hơn lợi ích. Nếu muốn bỏ: xoá đúng 1 dòng |
| 16 | Không tạo trigger `updated_at` | Quy tắc 3 định nghĩa `updated_at` là cột có `DEFAULT now()`; quyết định "trigger hay app chịu trách nhiệm" thuộc Wave 1 (xem §9) |
| 17 | Thêm 4 cột `*_blob_sha256` (attachment, drawing, material_item, itp_signoff) bên cạnh `*_rel` cũ | api-contract §4.3: blob content-addressed. File cũ vẫn nằm trong cây thư mục dự án (luật S114) nên không xoá `*_rel` |
| 18 | Thêm `windows_sid`, `upn`, `oidc_subject` vào `app_user` | api-contract §7.3: cần map identity Windows/OIDC |
| 19 | **`item_activity.actor_id` → `actor_welder_id BIGINT REFERENCES welder(id)`** | Bằng chứng hệ cũ: cột này được ghi bằng `SELECT welder_id FROM assignment WHERE id = @asg` (`ItemService.RecordWeld`) ⇒ là **thợ hàn**, không phải user. Tên cũ mơ hồ; nay có FK thật. (`audit_log.actor_id` là cột khác — user đã thao tác — giữ nguyên.) |
| 20 | **`app_user.password_hash` → nullable** | Khi chuyển sang OIDC, tài khoản được tạo từ nhà cung cấp danh tính nên không có mật khẩu cục bộ; `NOT NULL` sẽ chặn việc tạo user OIDC. Chỉ tài khoản cục bộ mới có hash. |
| 21 | **`org` khai báo `created_by`/`updated_by` trần, FK gắn sau bằng `DO` block** | Vòng lặp FK: `org.created_by → app_user` mà `app_user.org_id → org`. Postgres không cho giải quyết vòng lặp bằng hai `CREATE TABLE` liên tiếp. `DO` block có guard `pg_constraint` ⇒ **idempotent**, chạy lại script không báo lỗi. |
| 22 | **`weld_map_row.batch_id` → NOT NULL** | Nếu nullable thì dòng có `batch_id` NULL không bị unique `(weld_map_drawing_no, joint_no, batch_id)` ràng buộc ⇒ ràng buộc đó vô dụng với chính các dòng đó. Mọi dòng Weld Map phải thuộc một lô import. |
| 23 | **Tập giá trị `status` mới** cho `itp_document` / `milestone` / `itp_line` | **ĐÂY LÀ LỰA CHỌN CỦA TÔI, KHÔNG PHẢI TỪ ĐẶC TẢ.** `plan-platform-v2` §2.4 chỉ nêu giá trị mặc định, không liệt kê tập hợp: `itp_document` = `Draft/Issued/Approved/Superseded`; `milestone` = `Planned/InProgress/Complete/Hold/Delayed/Cancelled`; `itp_line.status` tái dùng vocabulary của `item_activity` (`Planned/InProgress/Passed/Failed/Hold/Waived/N/A`). Cần người review xác nhận. |

---

## 8. Kiểu dữ liệu

| Kiểu cũ (SQLite) | Kiểu mới (Postgres) | Áp dụng cho |
|---|---|---|
| `TEXT` (ngày thuần) | `DATE` | `dob`, `date_of_test`, `valid_until`, `expiry_date`, `mobilized_date`, `demob_date`, `registered_date`, `event_date`, `welded_date`, `planned_date`, `actual_date`, `due_date`, `closed_on`, `raised_on`, `issued_date`, `effective_date`, `start_date`, `end_date`, `completed_date`, `talk_date`, `valid_from`, `valid_to`, `target_date`, `invoice_date`, `signed_date`, `received_date`, `issue_date`, `examined_on`, `issued_on`, `due_on` |
| `TEXT` (thời gian có giờ) | `TIMESTAMPTZ` | `created_at`, `updated_at`, `last_login_at`, `locked_until`, `sent_at`, `dismissed_at`, `rescheduled_at`, `done_at`, `exported_at`, `imported_at`, `folder_created_at` |
| `REAL` | `NUMERIC` | xem §6 #10 |
| `INTEGER` 0/1 (cờ) | `BOOLEAN` | `app_user.is_active`, `ndt_result.cyclic_loading`, `hse_event.closed` |
| `TEXT` (JSON) | `JSONB` | `audit_log.before_json/after_json/diff_json`, `qac_source_row.fields_json`, `weld_map_row.extra_json`, + 5 khối cấu hình của `project` (riêng `idempotency_record.response_body` là `TEXT` thuần từ migration 0004 — JSONB viết lại định dạng, còn replay phải trả ĐÚNG bytes lần đầu) |
| `INTEGER` | `BIGINT` | mọi khoá chính (`GENERATED ALWAYS AS IDENTITY`) |
| `TEXT` + `COLLATE NOCASE` | `citext` | xem bảng bên dưới |

**Cột `citext`** (có index `NOCASE` trong DDL cũ, hoặc được liệt kê trong quy tắc 8) — 27 cột:
`app_user.username`, `org.code`, `project.code`, `welder.name`, `supplier.name`, `supplier.code`,
`certificate.issuer_cert_no`, `item.code`, `item.system_ref`, `drawing.number`, `drawing.revision`,
`wps_document.wps_no`, `wps_revision.revision`, `wps_revision.discipline`, `wps_revision.process`,
`material_issue.heat_number`, `material_issue.material_spec`, `material_issue.grade`,
`qac_source_row.piece_mark_no`, `qac_source_row.weld_map_drawing_no`, `qac_source_row.joint_no`,
`weld_map_row.piece_mark_no`, `weld_map_row.weld_map_drawing_no`, `weld_map_row.joint_no`,
`material_item.heat_no`, `permit.permit_no`, `itp_document.code`.

**Cột giữ `TEXT` cố ý** (index của chúng trong DDL cũ **không** có `NOCASE`, nên đổi sang `citext`
sẽ *siết chặt* hơn hệ cũ):
`welder.id_number`, `certificate.code` (mã quy trình), `certificate.discipline`,
`weld_map_row.*` (trừ 3 cột `citext` ở trên), `qac_source_row.thickness_mm` / `ut_percent` /
`mt_percent`, `weld_map_row.ut_percent` / `length_weld` / `thickness_weld` (giữ **nguyên văn** chuỗi
từ workbook khách, kể cả `"100%"` hay `"12,5"` — số ở đây là *dữ liệu*, không phải *giá trị đo*).

---

## 9. Câu hỏi mở — cần người khác xác nhận

> ⚠️ **Danh sách CHÍNH THỨC nằm ở [`../docs/implementation-plan.md`](../docs/implementation-plan.md) §9** —
> đó là bản **gộp** của mọi câu hỏi mở của dự án (18 mục, 3 mục chặn việc viết code). Mục
> dưới đây chỉ nêu phần **riêng của schema**, và được đánh số theo đúng danh sách chính.

> Những mục đã được giải quyết trong vòng review này không còn nằm ở đây: `org_id` cho
> `app_user`/`project` (S1), `actor_id` của `item_activity` (S2), `password_hash` nullable (S3),
> `weld_map_row.batch_id` NOT NULL (S4), và số bảng 44 (42 bảng đầu đã được xác nhận; 2 bảng hạ
> tầng của migration `0002_auth.sql` không thuộc đối chiếu với DDL cũ).

1. **`app_user.role`** — giữ `CHECK (Admin, Operator)` hay mở rộng cho RBAC của server (OIDC)?
   → **danh sách chính #2 (chặn W1-05, W1-09)**
2. **`updated_at`** — trigger hay app tự set? → **danh sách chính #4**
3. **`welder.id_number`** — unique phân biệt hoa/thường (giữ nguyên hệ cũ) hay không phân biệt?
   → **danh sách chính #13**
4. **Tập giá trị `status` mới** cho `itp_document` / `milestone` / `itp_line` — đây là **lựa chọn
   của tôi, không phải từ đặc tả** (§7 #23). Cần xác nhận hoặc thay tập giá trị.
   → **danh sách chính #3 (chặn W2-09, W2-10, W2-11)**
5. **`material_item.heat_no` unique theo dự án** — số heat của nhà máy có thể trùng giữa 2 dự án
   (cùng nhà máy, cùng lô) ⇒ đúng khi tách theo dự án, nhưng nếu cần tra cứu toàn hệ thống thì phải
   bỏ unique hoặc thêm bảng `material_heat` cấp công ty. → **danh sách chính #12**
6. **`push_subscription`**: api-contract §7.3 ghi `endpoint` là **unique**, còn đội yêu cầu unique
   `(device_id, endpoint)`. Schema theo yêu cầu của đội (composite) + thêm index thường trên
   `endpoint`. Nếu API cần "endpoint là duy nhất toàn hệ thống" thì đổi thành unique trên
   `endpoint` — một dòng. → **danh sách chính #14**
7. **`idempotency_record`**: dùng khoá `(org_id, key)` thay vì `key` thuần (§7 #12) — cần xác nhận.
   → **danh sách chính #15**
8. **Xoá `org`** — gốc phân tầng: xoá tổ chức thì mọi bảng cấp công ty và dự án của nó mồ côi.
   Cần quyết định "xoá org" là gì (chặn? cascade? chỉ vô hiệu hoá?). → **danh sách chính #16**
9. **`item_activity.actor_welder_id` xoá thợ thì sao?** — FK không có `ON DELETE`, nên xoá thợ sẽ
   bị chặn nếu còn activity. Cần xác nhận: cho phép (CASCADE) hay giữ chặn?

---

## 10. Pre-flight data checks trước khi migrate

### Bắt buộc — siết unique thành `citext`

Hai unique index dưới đây **siết chặt hơn hệ cũ** (hệ cũ: unique phân biệt hoa/thường + index
phụ NOCASE; hệ mới: cột `citext` ⇒ unique không phân biệt hoa/thường):

| Index | Kiểm tra bắt buộc |
|---|---|
| `idx_cert_issuer` (`certificate.issuer_cert_no`) | quét dữ liệu cũ: có **cặp giá trị khác hoa/thường cùng tồn tại** không (vd `ABC` và `abc`)? Nếu có ⇒ phải có **quyết định gộp** (giữ 1, gộp/sửa cái còn lại, hoặc đánh dấu 1 chứng chỉ là `superseded_by`) **trước khi** siết index — nếu không, migration sẽ fail ở unique index. |
| `idx_weld_map_identity` (`weld_map_row`) | quét theo `(weld_map_drawing_no, joint_no)` sau khi chuẩn hoá lowercase: có cặp trùng khác hoa/thường không? Cùng cách: phải quyết định gộp trước. |

`welder.id_number` **không** bị siết (index cũ không có NOCASE ⇒ giữ `TEXT`), nhưng vẫn cần
chuẩn hoá `''`/NULL và kiểm tra trùng.

### Bắt buộc — `weld_map_row.batch_id` NOT NULL

DDL cũ cho phép `batch_id` NULL. Trước khi migrate phải **backfill**: mọi dòng Weld Map cũ phải
được gán một `qac_import_batch` (tạo một lô "bootstrap" cho các dòng không có lô nào), nếu không
lệnh `SET NOT NULL` sẽ fail. Kiểm: `SELECT count(*) FROM weld_map_row WHERE batch_id IS NULL;`

### Bắt buộc — `app_user.org_id` / `project.org_id` NOT NULL

Bảng cũ không có cột này ⇒ ETL phải gán tổ chức cho mọi user và mọi dự án. Cần quyết định: một
tổ chức mặc định cho toàn bộ dữ liệu cũ, hay nhiều tổ chức theo cách tách?

### Khác

- `diff_json` / `before_json` / `after_json` → `JSONB`: writer cũ (`AuditLog.Append`) **đã validate
  JSON trước khi ghi**, nên dữ liệu audit hiện có là JSON hợp lệ. Vẫn nên chạy một pass kiểm tra
  JSON trước khi cast, phòng các dòng ghi bằng đường khác (import hàng loạt).
- Cột ngày: dữ liệu cũ là chuỗi ISO `YYYY-MM-DD` ⇒ cast thẳng sang `DATE` được. Cột chỉ có giờ
  (`HH:mm:ss`) trong `TEXT` cũ sẽ **không** cast được — cần quyết định quy ước trước khi migrate.
- `project.json` → 5 khối JSONB: key lấy từ `ProjectsService.ProjectMeta` + `Extra`:
  `qacSettings`, `formTemplates` (có kiểu) và `weldMap`, `weldMapRev`, `registerTemplate`, `rev`
  (`JsonExtensionData`).
- `item_activity.actor_id` → `actor_welder_id`: ETL copy thẳng giá trị (cùng nghĩa), nhưng phải
  kiểm các giá trị không còn tồn tại trong `welder` (FK mới ⇒ lệnh insert sẽ fail).
- Bảng mô hình A không có `version` ⇒ khi ETL ghi vào đó, **không** được dựa vào `version` để chống
  ghi đè; tính append-only phải do ETL tự bảo đảm.

---

## 11. Việc chưa làm trong Wave 0 (để Wave 1 tiếp)

- Không có `VIEWS`, `TRIGGER`, `FUNCTION`, `PROCEDURE` — schema này chỉ là **bảng + index**
  (ngoại trừ 1 `DO` block idempotent để gắn FK của `org`).
- Không có RLS (row-level security) cho multi-org — sẽ thêm khi `org_id` đã có mặt ở mọi bảng.
- Không có seed data (tổ chức, user admin đầu tiên).
- Không có `migration` script dữ liệu `welders.db` / `project.db` → PostgreSQL.
- `updated_at` chưa có trigger (§9 #2).
- Chưa có bảng `blob` (metadata blob store) — blob hiện chỉ là file content-addressed theo `sha256`.
