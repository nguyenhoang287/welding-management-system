# QC Data Control — chuẩn hoá mapping & import/export (kế hoạch v1.2)

**Ngày:** 05/12/2026
**Trạng thái (05/12/2026, đợt hoàn thiện cuối):** đã triển khai P0–P4 trên working tree và **qua gate**:
`fmt --check` / `check` / `clippy -D warnings` / `cargo-deny` PASS, workspace **656 PASS / 0 fail**,
baseline `0039 / 66 bảng / 656 test` OK, `verify-api.py` **98 path / 132 operation** đều trả lời,
3 smoke QC (`wms-qc-smoke`, `wms-qc-import-smoke`, `wms-data-control-import-smoke`) +
`scripts/verify-qc-data-control.py` PASS, `scripts/seed-data-control-sample.py` chạy 2 lần (lần hai
idempotent: 0 mới / 32 đã có). Migration `0026`–`0039` đã chạy trên DB clone + dev. Đợt cuối đóng nốt:
trigger `0039` đồng bộ `joint`/`joint_ndt_requirement` với mọi writer, `GET /qc/orphan-joints`,
`inspector_user_id` ghi từ tài khoản thao tác, import QC bỏ cột Inspector + warning, audit
`data_control` có `operation_id`, seed Data Control golden. **Bổ sung sau rà soát (05/12/2026):**
`LAM` = UT lamination check — `%LAM > 0` đóng bằng UT `Accept` **và** báo cáo `Lamination`; thiếu
báo cáo ⇒ `Missing lamination report` (xem §3.3 + D32), áp cho cả Data Control, QC summary/job
approval và Weld Summary. Đã commit local theo baseline AGENTS, **chưa push**.
**Phạm vi:** `GET/PATCH /data-control`, `GET /qc-grid/{kind}`, read model `qc_data`, 6 bảng `qc_*`,
`report_document(_joint)`, `weld_map_row`, `joint_stage_event`, đường import/export QC, desktop grid,
thống kê manager.
**Ngoài phạm vi:** blob store, `register:export`/`weld-map:export` theo §4.2 (chưa implement),
NCR/CAPA, repair-rate analytics, web app.

> Tài liệu này thay thế phần "kế hoạch" trong các lần trao đổi trước. Nguồn sự thật khi lệch:
> working tree + PostgreSQL dev 5433 + `docs/api-contract.md`.

---

## 1. Quyết định đã chốt

| # | Chủ đề | Quyết định |
|---|---|---|
| 1 | `%UT/%RT/%MT/%PT/%PAUT/%PWHT/%LAM` | Chuẩn hoá sang numeric. **`1` nghĩa là 100%** (quy ước cũ) |
| 2 | 6 cột request Fit-up/Visual (+4 ô ở `qc-grid/fit-up`, `qc-grid/visual`) | **Đóng băng** — không sửa qua lưới |
| 3 | `ndtRequestNo/Date/Remark` | **Cấm sửa từ lưới per-joint**; sửa qua màn Request NDT |
| 4 | Import Data Control | **Chỉ metadata**; mọi cột evidence bị từ chối bằng `rowErrors` |
| 5 | Dữ liệu QC nhập sai | **Cho phép amend**, giữ lịch sử, **maker-checker bắt buộc** |
| 6 | Spool | Là một cụm chi tiết; **làm** `spool` + hold/release theo spool |
| 7 | `inspector` | **FK theo tài khoản thao tác** (`app_user`) |
| 8 | Bảng legacy `item`/`item_activity`/`ndt_result`/`quality_event`/`weld_event` | **Đánh dấu deprecated**, không xoá |
| 9 | Định danh joint | **Làm bảng `joint` canonical**; QC vẫn giữ natural key + trigger tồn tại |
| 10 | Ngày trong workbook khách | Giữ `dd/MM/yyyy` (text) |
| 11 | Quy mô | **Một database**, phân tách bằng `project_id` + `org_id`; không tách DB theo dự án |
| 12 | Hold theo Spool | **Có** tính vào `Status`/`Error Info` của Data Control |
| 13 | Dashboard manager | Phản ánh QC Data → đọc `qc_*`, không đọc bảng legacy |
| 14 | Phạm vi amend | Gồm trường của result **+ `coverage_percent`** |
| 15 | Nhà thầu NDT | Có **tài khoản riêng** để nhập; không có `quality.approve` |

---

## 2. Hiện trạng đã kiểm chứng (bằng chứng cho từng việc)

Đo trên working tree + PostgreSQL `127.0.0.1:5433` ngày 04/12/2026:

1. **`PATCH /data-control/rows` không sửa được 6 cột request.** `data_control::update_qc_requests` chạy
   `UPDATE qc_inspection`, trigger `wms_qc_reject_mutation` chặn. Đã chứng minh bằng SQL trong
   transaction đã rollback: `ERROR: QC history is append-only; table qc_inspection cannot be updated or deleted`.
   Desktop vẫn đánh dấu các cột đó editable (`wms-desktop/src/data_control.rs:44`,
   `wms-desktop/src/qc_grid.rs:78`).
2. **Mất liên kết report khi chỉ sửa ngày/ghi chú.** `upsert_report` `DELETE report_document_joint` trước,
   rồi `return Ok(())` nếu patch không có `report_no`. Dính `summaryReportDate`, `summaryRemark`,
   `irnReportDate`, `laminationReportDate`.
3. **Sửa header dùng chung từ lưới per-joint.** `update_ndt_request` ghi `qc_ndt_request` (mọi joint
   trong request), không kiểm version.
4. **`qc-grid/ndt` chọn sai report.** `qc_grid::latest_report` so sánh **chuỗi** `dd/MM/yyyy`.
5. **Hold Spool bị bỏ sót trong read model.** `qc/hold.rs` và `qc/approval.rs` resolve spool → joint
   (`extra_json->>'SpoolCode'`, fallback `piece_mark_no`), nhưng `qc_data::load` chỉ đếm
   `target_type='Joint'` ⇒ Data Control/Weld Summary có thể báo `Completed` khi spool đang hold.
6. **Ba parser cho cùng một cột phần trăm TEXT:** `data_control::required` (f64),
   `qc::joint_required_methods` (Decimal), `ndt_request::required` (Decimal).
7. **Natural key không có bảng cha, không FK.** DB dev có 1 inspection mồ côi (`WM-EXAMPLE/J-1`);
   `qc_data::load` **im lặng bỏ** joint không có trong weld map.
8. **Con trỏ chéo hai chiều, tên cột sai bảng đích:** `qc_inspection.result_inspection_id`/`repair_id`,
   `qc_inspection_result.inspection_id` (UNIQUE), `qc_repair.inspection_id` (**trỏ result**),
   `qc_repair.reexam_inspection_id`, `qc_inspection_defect.inspection_id` (**trỏ result**).
   Không có ràng buộc nào bắt hai chiều khớp nhau; `wms_qc_reject_mutation` không so `ndt_request_id`.
9. **Ba danh tính request trên một dòng:** `request_id` (`QC-<hex>`, UNIQUE), `request_no` (text),
   `ndt_request_id` (FK). `inspector` là text tự do ở cả `qc_inspection` và `qc_inspection_result`.
10. **"Giá trị hiệu lực" chọn theo `max(id)`**; không có `attempt_no`. DB dev có 10 inspection `VT`
    trùng trên `D-101/J-01`.
11. **Nhiều giá trị trong một ô:** `welderId` nối `/`, `ndtTechnician` nối `, `, chỉ 1 defect mới nhất,
    `defectId` là surrogate id.
12. **`Status` và `Error Info` mâu thuẫn:** `completion()` không xét Fit-up/Visual/PWHT/MTAG/repair mở.
13. **Ba không gian `report_no`:** `qc_inspection_result` (unique/project), `report_document`
    (unique/project+kind), không giao nhau.
14. **Hiệu năng:** mỗi PATCH gọi lại `qc_data::load` **toàn project** để trả **một** dòng;
    `GET /data-control` load toàn project rồi lọc + phân trang trong Rust.
15. **Change feed/cache thiếu:** `qc_ndt_request`, `report_document`, `report_document_joint` không có
    trong `PROJECT_TABLES`; `invalidate_for_entity` rơi vào nhánh `other` (path vô nghĩa).
16. **Audit `data_control` chỉ có `after`** (`patch.values`), không có `before`.
17. **Import QC:** chỉ insert; trùng `(drawing, joint, method, request_date)` → 422; không gắn
    `ndt_request_id`; `coveragePercent` đi qua `f64`; `warnings` luôn rỗng; precheck quét toàn bộ
    `qc_inspection` + 1 query `report_no` mỗi dòng; **không có bảng batch** (audit ghi entity
    `qc_import_batch` không tồn tại); chunk 200 dòng/statement (hứa ở §4.1) chưa cài.
18. **Không có export/import cho workbook 104 cột.** `data_control::report_rows` viết sẵn nhưng không
    route nào gọi. `export_qc_inspections` không ghi `export_log` (contract nói có).
19. **Manager đọc bảng legacy:** `wms-manager/src/core/sqlite.rs` đếm `ndt_result`/`weld_event`;
    bộ lọc audit không có `qc_*`.
20. **Golden dataset yếu:** `scripts/seed-sample-project.py` không tạo dữ liệu QC, không điền cột
    weld map của migration `0025`.
21. **`DataControlPatch.reason` là trường chết:** contract ghi bắt buộc cho evidence edit, nhưng
    `update()` không đọc nó (evidence bị từ chối trước).
22. **QC chưa production cutover** (`docs/rust-cutover-matrix.md`): chưa có dữ liệu production phải
    backfill ⇒ đây là thời điểm rẻ nhất để chuẩn hoá.

---

## 3. Mô hình dữ liệu mục tiêu

Nguyên tắc: **một sự thật nghiệp vụ, một nơi chứa**; số lượng là số; mỗi cột workbook có đúng một
nguồn; lịch sử không bị sửa đè.

### 3.1 Migration mới (không sửa file đã chạy)

| File | Nội dung |
|---|---|
| `0026_qc_joint_spool.sql` | `joint`, `spool`, backfill, trigger `wms_qc_require_joint` |
| `0027_qc_ndt_requirement.sql` | `joint_ndt_requirement` numeric + backfill + `needs_review` |
| `0028_qc_inspector_user.sql` | `inspector_user_id` trên `qc_inspection` + `qc_inspection_result`, backfill từ `created_by` |
| `0029_qc_result_amendment.sql` | `qc_inspection_result_amendment` + `qc_report_number` + backfill |
| `0030_qc_column_rename_guard.sql` | đổi tên cột gây hiểu nhầm + guard con trỏ hai chiều + whitelist `ndt_request_id` |
| `0031_qc_import_batch.sql` | `qc_import_batch` + `qc_import_source_row` |
| `0032_qc_contractor_role.sql` | seed role `ndt-contractor` |
| `0033_qc_legacy_deprecate.sql` | `COMMENT ON TABLE` đánh dấu deprecated |
| `0034_qc_attempt_no.sql` | `qc_inspection.attempt_no` + unique `(joint, method, attempt)` + guard |
| `0035_qc_ndt_request_issuer.sql` | `qc_ndt_request.issued_to_user_id` + lọc phạm vi nhà thầu |
| `0036_joint_wps_link.sql` | `joint.wps_revision_id` + `wps_no_raw` + cờ `wps_needs_review`; backfill từ weld map |
| `0037_project_timezone.sql` | `project.timezone` (IANA, mặc định `Asia/Ho_Chi_Minh`) |
| `0038_qc_report_number_cross_type.sql` | trigger `qc_report_number` ném 23505 khi number đã thuộc nguồn khác (422, không im lặng) |
| `0039_qc_requirement_backfill.sql` | trigger đồng bộ `joint` + `joint_ndt_requirement` với **mọi** writer của `weld_map_row`; backfill lại hình chiếu số từ dòng mới nhất (dòng `needs_review` không bị ghi đè) |

### 3.2 `joint` + `spool` (0026)

```sql
CREATE TABLE IF NOT EXISTS spool (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    code        CITEXT NOT NULL,
    name        TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_spool_project_code ON spool (project_id, code);

CREATE TABLE IF NOT EXISTS joint (
    id                   BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id           BIGINT NOT NULL REFERENCES project(id),
    weld_map_drawing_no  CITEXT NOT NULL,
    joint_no             CITEXT NOT NULL,
    spool_id             BIGINT REFERENCES spool(id),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by           BIGINT REFERENCES app_user(id),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by           BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_joint_natural
    ON joint (project_id, weld_map_drawing_no, joint_no);
CREATE INDEX IF NOT EXISTS idx_joint_spool ON joint (spool_id) WHERE spool_id IS NOT NULL;
```

- Backfill `joint` từ `weld_map_row` (`DISTINCT ON (weld_map_drawing_no, joint_no) … ORDER BY id DESC`),
  chỉ lấy dòng có `weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL`.
- Backfill `spool` từ **đúng nguồn `qc/hold.rs` đang dùng**: `extra_json->>'SpoolCode'`, fallback
  `piece_mark_no`. Không đổi ngữ nghĩa hiện hành.
- Trigger `wms_qc_require_joint()` (BEFORE INSERT) trên `qc_inspection`, `qc_inspection_result`,
  `qc_repair`, `qc_hold_event` (khi `target_type='Joint'`), `report_document_joint`,
  `joint_stage_event`: joint không tồn tại → `RAISE EXCEPTION` có thông báo rõ. Thay cho
  `qc::require_joint` chỉ ở tầng code.
- **Không** thêm `joint_id` vào các bảng QC ở đợt này (đổi toàn bộ query + change feed); để đợt sau.
- Joint mồ côi hiện có → đưa vào queue (báo cáo + endpoint đọc), **không** tự tạo joint giả.

### 3.3 %NDT numeric (0027)

```sql
CREATE TABLE IF NOT EXISTS joint_ndt_requirement (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id   BIGINT NOT NULL REFERENCES project(id),
    joint_id     BIGINT NOT NULL REFERENCES joint(id),
    method       TEXT NOT NULL,
    percent      NUMERIC(6,2) NOT NULL CHECK (percent >= 0 AND percent <= 100),
    raw_text     TEXT,
    needs_review BOOLEAN NOT NULL DEFAULT false,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by   BIGINT REFERENCES app_user(id),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by   BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_joint_ndt_requirement
    ON joint_ndt_requirement (joint_id, method);
```

- `method` ∈ `('UT','PAUT','RT','MT','PT','MTAG','PWHT','LAM')` — `LAM` là `utlam_percent`.
- `weld_map_row.*_percent` **giữ nguyên** làm raw, không xoá.
- Quy tắc backfill (đã chốt `1` = 100%):

| Text hiện tại | `percent` | `needs_review` |
|---|---|---|
| trống / `0` | 0 | false |
| `1` | 100 | false |
| số nguyên `2..=100` | giữ nguyên | false |
| `>100` | — | giữ raw, `needs_review=true`, không ghi `percent` |
| `0 < x < 1`, hoặc có phần thập phân | — | `needs_review=true` |

- Kiểm tra chéo: `percent < 100` nhưng `length_ndt = length_weld` → `needs_review=true`.
- Một hàm thuần duy nhất trong `wms-core`: `required_methods(&[Requirement]) -> Vec<Method>`.
  Xoá 3 parser cũ.
- Dữ liệu cũ **không bị ghi đè** khi chưa duyệt `needs_review`.
- **`LAM` là UT lamination check (bổ sung 05/12/2026):** LAM không phải phương pháp NDT thứ 11 —
  chứng từ là UT, nên `inspection_method("LAM") = "UT"` (LAM đóng bằng một UT `Accept`). Nhưng khách
  còn nhận **báo cáo lamination** riêng, nên khi `%LAM > 0`: `Status` chỉ `Completed` khi có **cả**
  UT `Accept` **và** `report_document` kind `Lamination` có `report_no`; thiếu báo cáo ⇒ `Error Info`
  có `Missing lamination report`. Luật này nằm trong `wms_core` và dùng chung cho Data Control,
  QC summary/job approval và Weld Summary.
  *Chưa làm (module Lamination):* `laminationRequestNo/Date`, `laminationResult` vẫn trống; nếu khách
  cần kết quả lamination độc lập thì phải thêm method `LAM` vào catalogue + CHECK DB + UI (slice riêng).

### 3.4 `inspector` FK (0028)

- Thêm `inspector_user_id BIGINT REFERENCES app_user(id)` vào `qc_inspection` và
  `qc_inspection_result`. Giữ cột `inspector` text làm snapshot hiển thị/legacy.
- Backfill: `inspector_user_id = created_by` (đúng nghĩa "tài khoản thao tác").
- `ndtTechnician`, `visualInspector` đọc từ FK (tên hiển thị), không đọc text.
- File nhà thầu: cột `Inspector`/`ResultInspector` bị **bỏ qua + warning**; inspector là tài khoản
  đang import (nhà thầu). Không còn trường hợp null ⇒ `NotJudged` không còn phát sinh từ thiếu inspector.

### 3.5 Amend có maker-checker (0029)

```sql
CREATE TABLE IF NOT EXISTS qc_inspection_result_amendment (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    result_id     BIGINT NOT NULL REFERENCES qc_inspection_result(id),
    status        TEXT NOT NULL DEFAULT 'Prepared'
                  CHECK (status IN ('Prepared','Applied','Rejected')),
    reason        TEXT NOT NULL CHECK (btrim(reason) <> ''),
    before_json   JSONB NOT NULL,
    after_json    JSONB NOT NULL,
    proposed_by   BIGINT NOT NULL REFERENCES app_user(id),
    proposed_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_by    BIGINT REFERENCES app_user(id),
    decided_at    TIMESTAMPTZ,
    decision_note TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- Một amendment đang mở cho mỗi result.
CREATE UNIQUE INDEX IF NOT EXISTS uq_qc_amendment_open
    ON qc_inspection_result_amendment (result_id) WHERE status = 'Prepared';
CREATE INDEX IF NOT EXISTS idx_qc_amendment_project_created
    ON qc_inspection_result_amendment (project_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_qc_amendment_result
    ON qc_inspection_result_amendment (result_id, id DESC);
```

- Trigger `wms_qc_amendment_guard_mutation()` theo đúng khuôn `wms_qc_job_guard_mutation`:
  cấm DELETE; cấm đổi `result_id/project_id/proposed_by/proposed_at/before_json/reason`;
  `decided_by = proposed_by` → chặn self-approve; `Applied`/`Rejected` đóng băng;
  `Applied` yêu cầu `decided_by`, `decided_at`, `decision_note`, `after_json` khác `before_json`.
- **Giá trị hiệu lực = amendment `Applied` mới nhất** (đọc bằng `LATERAL` trong `qc_data::load`).
  Không thêm con trỏ `current_amendment_id` ⇒ không phải mở rộng `wms_qc_reject_mutation`.
- Phạm vi amend (đã chốt #14): `report_no`, `inspection_date`, `acceptance_standard`,
  `acceptance_clause`, `result`, `inspector_user_id`, `notes` của result **+ `coverage_percent`**
  của `qc_inspection`.
- `qc_report_number` — một không gian số báo cáo cho cả result và report document:

```sql
CREATE TABLE IF NOT EXISTS qc_report_number (
    project_id     BIGINT NOT NULL REFERENCES project(id),
    report_no_key  TEXT NOT NULL,           -- lower(btrim(report_no))
    source         TEXT NOT NULL CHECK (source IN ('Result','Document')),
    result_id      BIGINT REFERENCES qc_inspection_result(id),
    amendment_id   BIGINT REFERENCES qc_inspection_result_amendment(id),
    document_id    BIGINT REFERENCES report_document(id),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, report_no_key)
);
```

  Trigger giữ bảng này đồng bộ khi insert result / apply amendment / upsert document; backfill từ dữ
  liệu hiện có (nếu đã trùng số giữa result và document → báo cáo, **không** tự sửa).
- Luật chặn khi apply (tầng service + test):
  - result thuộc `qc_job_approval` đã `Approved` → **422** (phải tạo revision job mới; snapshot bất biến).
  - result có `qc_repair` đang mở và amendment đổi `result` → **422**.
  - `report_no` hiệu lực trùng trong project → **422** (không 500).
  - `Accept` vẫn phải đủ report/standard/clause sau khi amend.

### 3.6 Tên cột + guard (0030)

- `qc_inspection_defect.inspection_id` → `result_id`; `qc_repair.inspection_id` → `result_id`
  (đổi tên bằng `ALTER TABLE … RENAME COLUMN`, cập nhật toàn bộ SQL + `wms_qc_guard_same_joint`).
- Thêm guard: `qc_inspection.result_inspection_id` phải trỏ tới result có `inspection_id` = chính
  inspection đó (đóng lỗ hổng "hai chiều lệch nhau").
- Bổ sung `ndt_request_id` vào danh sách cột bất biến trong `wms_qc_reject_mutation`.

### 3.7 Batch import (0031)

```sql
CREATE TABLE IF NOT EXISTS qc_import_batch (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id        BIGINT NOT NULL REFERENCES project(id),
    dataset_kind      TEXT NOT NULL CHECK (dataset_kind IN ('QC','DataControl')),
    source_name       TEXT NOT NULL,
    source_sha256     TEXT NOT NULL,
    source_sheet      TEXT NOT NULL,
    row_count         INTEGER NOT NULL,
    mapping_revision  TEXT NOT NULL,
    operation_id      TEXT,
    imported_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by        BIGINT REFERENCES app_user(id)
);
CREATE TABLE IF NOT EXISTS qc_import_source_row (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    batch_id    BIGINT NOT NULL REFERENCES qc_import_batch(id) ON DELETE CASCADE,
    source_row  INTEGER NOT NULL,
    fields_json JSONB NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_qc_import_source_row ON qc_import_source_row (batch_id, source_row);
```

- Mọi import QC và Data Control ghi batch + raw row (nguyên văn) trong **cùng transaction** với dữ liệu.
- `audit_log` entity `qc_import_batch` từ nay trỏ tới `id` thật.

### 3.8 Role nhà thầu (0032) và legacy (0033)

- Role `ndt-contractor`: `quality.view` + `quality.edit`. **Không** `quality.approve`, **không**
  `weldmap.edit`, **không** `production.*`.
- `COMMENT ON TABLE item/item_activity/ndt_result/quality_event/weld_event` =
  `'DEPRECATED: dùng qc_inspection/qc_inspection_result/joint_stage_event; xem docs/...'`.
  `punch_item.ndt_result_id` giữ nguyên nhưng ghi chú deprecated.
- Manager phải chuyển thống kê sang `qc_*` **trước** khi gắn nhãn (P3).

---

## 4. Bảng đối chiếu 104 cột Data Control → nguồn

Ký hiệu: **W** = `weld_map_row` (dòng mới nhất theo natural key), **J** = `joint`,
**R** = `joint_ndt_requirement`, **I** = `qc_inspection`, **RES** = `qc_inspection_result`,
**D** = `qc_inspection_defect`, **DOC** = `report_document`, **REQ** = `qc_ndt_request`,
**E** = `joint_stage_event`, **S** = suy dẫn (luật thuần `wms-core`).

| # | key | header | Nguồn hiện tại | Sau chuẩn hoá | Ghi chú |
|---|---|---|---|---|---|
| 1 | isSubcontractor | IsSubContractor | W.is_subcontractor | W (giữ) | editable |
| 2 | facility | Facility | W.facility_code | W | editable |
| 3 | drawingNo | Drawing No. | natural key | **J** | frozen |
| 4 | jointNo | Joint No. | natural key | **J** | frozen |
| 5 | weldType | Weld Type | W.weld_type | W | editable |
| 6 | weldCategory | Weld Category | W.structural_category → fallback W.cat | W.structural_category | bỏ fallback mơ hồ |
| 7 | revNo | Rev.No | W.wm_rev → rev → afc_rev | W.wm_rev | 3 nguồn fallback → chốt 1 |
| 8 | sheet | Sheet | W.wm_sheet → afc_sheet | W.wm_sheet | chốt 1 |
| 9 | location | Location | W.weld_location | W | editable |
| 10 | drawingLocation | DrawingLocation | W.drawing_location | W | editable |
| 11 | weldPosition | Weld Position | W.weld_position | W | editable |
| 12 | wpsNo | WPS No. | W.wps_no (text) | W.wps_no + FK `wps_revision` (P1g) | chưa có FK |
| 13 | lamRate | LAMRate | W.utlam_percent (text) | **R** method `LAM` | numeric |
| 14 | utPercent | %UT | W.ut_percent | **R** `UT` | numeric |
| 15 | pautPercent | %PAUT | W.paut_percent | **R** `PAUT` | numeric |
| 16 | rtPercent | %RT | W.rt_percent | **R** `RT` | numeric |
| 17 | mtPercent | %MT | W.mt_percent | **R** `MT` | numeric |
| 18 | ptPercent | %PT | W.pt_percent | **R** `PT` | numeric |
| 19 | pwhtPercent | %PWHT | W.pwht_percent | **R** `PWHT` | numeric |
| 20 | ndtByLength | NDTByLength | **không có nguồn** | — | xem §4.1 |
| 21 | size | Size | W.size | W | editable |
| 22 | length | Length | W.length_weld | W | editable |
| 23 | lengthNdt | LengthNDT | W.length_ndt | W | editable |
| 24 | thick | Thick | W.thickness_weld | W | editable |
| 25 | lamThicknessMm | LamThickness_mm | W.lam_thickness_mm | W | editable |
| 26 | consumableLotNo | WeldingConsumableLotNo | W.consumable_lot_no | W | editable |
| 27 | welderId | Welder ID | S: tên thợ từ E(Welding) nối `/` | S từ `welder` FK | header nói "ID", nội dung là tên |
| 28 | defectId | Defect ID | D.id (mới nhất) | D.id → mã ổn định | đang lộ surrogate id |
| 29 | defectLengthSize | Defect Length | D.size | D.size | chỉ 1 defect |
| 30 | defectLength | Defect Length | D.length | D.length | |
| 31 | defectType | Type of Defect | D.defect_type | D | |
| 32 | defectTypeLength | Length of Defect Type | **không có nguồn** | — | xem §4.1 |
| 33 | defectLocation | Defect location | D.location | D | |
| 34 | fitUpRequestNo | Fit-Up Request No. | I(FitUp).request_no | I | **đóng băng** |
| 35 | fitUpRequestDate | Fit Up Request Date | I(FitUp).request_date | I | **đóng băng** |
| 36 | fitUpRemark | Fit-Up Remark | I(FitUp).notes | I | **đóng băng** |
| 37 | fitUpReportNo | Fit-Up Report No. | RES.report_no → fallback I.request_no | RES.report_no | bỏ fallback |
| 38 | fitUpReportDate | Fit-Up Report Date | RES.inspection_date | RES | |
| 39 | fitUpResult | Fit-up Result | RES.result → ACC/REJ/REP/RWK/PEND | RES (hiệu lực sau amend) | |
| 40 | pieceNo1 | Piece No.1 | W.piece_mark_no | W | editable |
| 41 | pieceDescription1 | Description 1 | W.piece_description | W | editable |
| 42 | pieceNo2 | Piece No.2 | W.piece_mark_no02 | W | editable |
| 43 | pieceDescription2 | Description 2 | W.piece_description_no02 | W | editable |
| 44 | visualRequestNo | Visual Request No. | I(VT).request_no | I | **đóng băng** |
| 45 | visualRequestDate | Visual Request Date | I(VT).request_date | I | **đóng băng** |
| 46 | weldingCompletedDate | Welding Completed Date | S: E(Welding).event_date mới nhất | S | |
| 47 | visualReportNo | Visual Report No. | RES.report_no → fallback request_no | RES.report_no | bỏ fallback |
| 48 | visualReportDate | Visual Report Date | RES.inspection_date | RES | |
| 49 | visualResult | Visual Result | RES.result | RES | |
| 50 | visualInspector | VisualInspectName | I/VT.inspector (text) | **inspector_user_id** | |
| 51 | visualRemark | Visual Remark | I(VT).notes | I | **đóng băng** |
| 52 | traceabilityReportNo | Traceability Report No. | DOC(Traceability).report_no | DOC | editable |
| 53 | irnReportNo | IRN Report No. | DOC(IRN).report_no | DOC | editable |
| 54 | irnReportDate | IRN Report Date | DOC(IRN).report_date | DOC | editable |
| 55 | qcTime | QCTime | S: RES.created_at (Local) | S (UTC → TZ dự án) | |
| 56 | qcDate | QCDate | S: RES.created_at (Local) | S | |
| 57 | lamFlag | LAM | S: required(utlam_percent) | S từ **R** | |
| 58 | utFlag | UT | S: required(ut_percent) | S từ **R** | |
| 59 | pautFlag | PAUT | S | S từ **R** | |
| 60 | rtFlag | RT | S | S từ **R** | |
| 61 | mtFlag | MT | S | S từ **R** | |
| 62 | ptFlag | PT | S | S từ **R** | |
| 63 | mtagFlag | MT (AG) | S: có I(MTAG) | S | |
| 64 | ndtRequested | NDT Rq | S: có REQ hoặc I.ndt_request_id | S | |
| 65 | qcVisualRemark | QC Visual Remark | RES.notes → fallback I.notes | RES.notes | bỏ fallback |
| 66 | ndtRequestNo | NDT Request No. | REQ.request_no (mới nhất) | REQ | **chỉ đọc** |
| 67 | ndtRequestDate | NDT Request Date | REQ.request_date | REQ | **chỉ đọc** |
| 68 | ndtRemark | NDT Remark | REQ.notes | REQ | **chỉ đọc** |
| 69 | utReportNo | UT Report No | RES(UT).report_no | RES (hiệu lực) | |
| 70 | utResult | UT Result | RES(UT).result | RES | |
| 71 | utReportDate | UT Report Date | RES(UT).inspection_date | RES | |
| 72 | utEntryDate | UT Entry Date | RES(UT).created_at (Local) | S | |
| 73 | pautReportNo | PAUTReportNo | RES(PAUT) | RES | |
| 74 | pautResult | PAUTResult | RES(PAUT) | RES | |
| 75 | pautReportDate | PAUTReportDate | RES(PAUT) | RES | |
| 76 | rtReportNo | RT Report No. | RES(RT) | RES | |
| 77 | rtResult | RT Result | RES(RT) | RES | |
| 78 | rtReportDate | RT Report Date | RES(RT) | RES | |
| 79 | mtReportNo | MT Report No | RES(MT) | RES | |
| 80 | mtResult | MT Result | RES(MT) | RES | |
| 81 | mtReportDate | MT Report Date | RES(MT) | RES | |
| 82 | ptReportNo | PT Report No. | RES(PT) | RES | |
| 83 | ptResult | PT Result | RES(PT) | RES | |
| 84 | ptReportDate | PT Report Date | RES(PT) | RES | |
| 85 | summaryReportNo | Summary Report No. | DOC(Summary).report_no | DOC | editable |
| 86 | summaryReportDate | Summary Report Date | DOC(Summary).report_date | DOC | editable (lỗi mất link — P0) |
| 87 | summaryRemark | Summary Remark | DOC(Summary).notes | DOC | editable (lỗi mất link — P0) |
| 88 | hardnessReportNo | Hardness Test Report No. | DOC(Hardness).report_no | DOC | editable |
| 89 | mtagReportNo | MTAGReportNo | RES(MTAG) | RES | |
| 90 | mtagResult | MT (AG) Result | RES(MTAG) | RES | |
| 91 | mtagReportDate | MT (AG) Report Date | RES(MTAG) | RES | |
| 92 | laminationRequestNo | LaminationTestRequestNo | **không có nguồn** | — | xem §4.1 |
| 93 | laminationRequestDate | LaminationTestRequestDate | **không có nguồn** | — | xem §4.1 |
| 94 | laminationReportNo | Lamination Test Report No. | DOC(Lamination).report_no | DOC | editable |
| 95 | laminationReportDate | Lamination Test Report Date | DOC(Lamination).report_date | DOC | editable (lỗi mất link — P0) |
| 96 | laminationResult | LaminationTestResult | **không có nguồn** | — | xem §4.1 |
| 97 | ndtTechnician | NDT Technician | S: tên inspector distinct nối `, ` | S từ **inspector_user_id** | |
| 98 | status | Status | S: `completion()` | S (một nguồn luật) | xem §5 |
| 99 | errorInfo | Error Info. | S: `data_issues()` nối `"; "` | S | |
| 100 | errorStatus | Error Status | S: 0/1 | S | |
| 101 | modifiedDate | Modified Date | S: `last_edit()` (Local) | S | |
| 102 | modifiedBy | Modified by User | S: `last_edit().by` | S | |
| 103 | deck | Deck | W.deck | W | editable |
| 104 | subDeck | SubDeck | W.sub_deck | W | editable |

### 4.1 Năm cột chưa có nguồn

`ndtByLength`, `defectTypeLength`, `laminationRequestNo`, `laminationRequestDate`, `laminationResult`
luôn trống. Ba lựa chọn cho từng cột (cần chốt, không chặn P0/P1):

1. **Bỏ khỏi hợp đồng** — nhưng `columns.rs` là hợp đồng với file khách, bỏ cột là thay đổi deliverable.
2. **Map sang nguồn có sẵn** — `ndtByLength` → `length_ndt`; `defectTypeLength` → `length` của defect;
   3 cột lamination → cần module Lamination (chưa có).
3. **Giữ trống có chủ đích** + ghi rõ trong docs và trong header phụ của file xuất.

Đề xuất: (2) cho `ndtByLength`/`defectTypeLength`, (3) cho 3 cột lamination cho tới khi có module.

### 4.2 Bốn catalogue còn lại

`WELD_SUMMARY_COLUMNS` (36), `FIT_UP_REPORT_COLUMNS` (21), `VISUAL_REPORT_COLUMNS` (31),
`NDT_REQUEST_COLUMNS` (23) đều chiếu từ cùng read model ⇒ hưởng lợi tự động từ §3 và §5.
Ba cột đặc biệt: `dupCopy` luôn `"0"` (hằng số giả — nên bỏ hoặc map thật);
`utRate`/`rtRate`/`mtRate` lấy từ `%UT`/`%RT`/`%MT`; `ndtReportNo`/`ndtReportDate` lấy
report mới nhất **qua 6 method** (đang so sánh chuỗi ngày — sửa ở P0).

---

## 5. Luật thuần (`wms-core`) cần thêm / đổi

| Hàm | Trách nhiệm | Thay thế |
|---|---|---|
| `spool_joints(spool_code, joints) -> Vec<JointKey>` | resolve spool → joint | logic trùng ở `qc/hold.rs`, `qc/approval.rs` |
| `required_methods(&[Requirement]) -> Vec<Method>` | method bắt buộc từ `joint_ndt_requirement` | 3 parser phần trăm |
| `normalize_requirement(text) -> RequirementOutcome` | `0`/`1`→100/`2..100`/review | — |
| `effective_result(result, amendments) -> EffectiveResult` | giá trị hiệu lực sau amend | `max(id)` rải rác |
| `completion(facts, required, holds) -> DataControlStatus` | **một** nguồn cho Status | `data_control::completion` |
| `data_issues(facts, required, …) -> Vec<String>` | Error Info | `data_control::data_issues` |
| `amendment_rules::can_propose / can_apply` | chặn self-approve, job Approved, repair mở, report trùng | — |

`completion` phải xét: mọi method bắt buộc `Accept`, **Fit-up và Visual `Accept`**, không còn
repair/re-exam mở, không hold joint **và không hold spool**, `PWHT`/`MTAG` theo requirement, và
**báo cáo `Lamination` khi `%LAM` bắt buộc**. `Status` và `Error Info` dùng **cùng** tập luật
⇒ không còn mâu thuẫn.

---

## 6. API mới / đổi

| Method | Path | Quyền | Ghi chú |
|---|---|---|---|
| POST | `/qc/inspections/{id}/result:amendments` | `quality.edit` | đề xuất amend (reason bắt buộc) |
| POST | `/qc/inspections/{id}/result:amendments/{amendmentId}:apply` | `quality.approve` | chặn tự duyệt; 422 khi job Approved / repair mở / report trùng |
| GET | `/qc/inspections/{id}/result:amendments` | `quality.view` | lịch sử amend |
| GET | `/data-control:export` | `quality.view` | 104 cột, `template=true`, ghi `export_log` |
| POST | `/data-control:import` | `weldmap.edit` + `quality.edit` | metadata-only, dry-run, all-or-nothing |
| PATCH | `/data-control/rows:batch` | như PATCH đơn | nhiều dòng / 1 transaction / 1 lần load |
| GET | `/qc/orphan-joints` | `quality.view` | queue joint mồ côi |

`PATCH /data-control/rows` (đơn) **giữ nguyên** cho tương thích outbox; batch là đường nhanh.
Mọi write vẫn bắt buộc `Idempotency-Key`, audit cùng transaction, 422 cho vi phạm luật (không 409),
409 chỉ cho version mismatch của weld map.

---

## 7. Import/export

### 7.1 Data Control (mới)

- **Export:** `GET /data-control:export` dựng workbook từ `DATA_CONTROL_COLUMNS` (header đúng
  chữ trong file khách, kể cả `UT Report No` không dấu chấm và `PAUTReportNo` không space),
  dùng `data_control::report_rows` + `wms_file::write_grid_styled`, freeze header, ngày
  `dd/MM/yyyy` **text**, `export_log` + audit. `template=true` → chỉ header + 1 dòng ví dụ
  (dòng ví dụ phải là joint **không có** trong weld map để upload nguyên file bị 422, giống QC).
- **Import:** `POST /data-control:import`, sheet đầu tiên, header tìm trong **20 dòng đầu**,
  khớp theo `header` catalogue **hoặc** `key`; `ImportCells` (trim, dot-decimal, `dd/MM/yyyy`).
  - Cột **metadata** → ghi: weld map (chỉ cột file mang, so `version`, audit before/after),
    report document (upsert + link).
  - Cột **evidence** (`*Result`, `*ReportNo` của 6 method NDT, `defect*`, `welderId`,
    `ndtTechnician`, `status`, `error*`, `modified*`, `*Flag`, `qcTime/qcDate`) →
    **`rowErrors`**, không bỏ im lặng.
  - Cột **đóng băng** (`fitUpRequest*`, `visualRequest*`, `ndtRequest*`) → `rowErrors`.
  - Cột **chưa có nguồn** (§4.1) → `warnings`.
  - `dryRun=true` → trả `rowErrors` + `warnings` + diff, **không ghi**.
  - Commit: một transaction, ghi `qc_import_batch` + `qc_import_source_row`, chunk 200 dòng/statement.
- **Round-trip:** export → sửa → import → đọc lại phải khớp từng ô metadata.

### 7.2 QC import (sửa)

- Giữ 2 sheet `Inspections` (15 cột) + `Defects` (9 cột) — **không đổi header** (file nhà thầu đang lưu hành).
- Cho phép **bổ sung lượt mới** và (qua sheet `Amendments` tuỳ chọn) đề xuất amend hàng loạt.
- Gắn `ndt_request_id` theo `RequestNo` (khớp `qc_ndt_request` của project).
- `coveragePercent` **không** qua `f64` (Decimal → Decimal).
- Precheck bằng index (`attempt_key`, `qc_report_number`) thay vì quét toàn bảng.
- `warnings` có nội dung thật (cột lạ, cột thiếu, `Inspector` bị bỏ qua).
- Ghi `qc_import_batch` + raw rows; `export_log` cho `GET /qc/inspections:export`.
- Bỏ đọc thừa ở `routes::import_qc_file`.

### 7.3 Chunk 200

Cài chunk 200 dòng/statement cho **mọi** import (materials, drawings, certificates, joint-stages,
weld map, QC, Data Control) trong một transaction; đo lại mốc 1000 dòng ≈ 120 ms trong §4.1.

---

## 8. Phân quyền

- Role mới `ndt-contractor` (migration 0032): `quality.view` + `quality.edit`.
- Nhà thầu **đề xuất** amend, QC **apply** ⇒ maker-checker tự nhiên.
- Không đổi catalogue key hiện có; không sửa migration `0006`/`0008`.
- Thêm nhãn role vào catalogue manager (`permission_label`/`permission_group`).
- Hạng chế đã biết: chưa lọc phạm vi theo nhà thầu (chỉ thấy request của mình). Slice riêng sau P1c:
  cần `qc_ndt_request.issued_to_user_id` hoặc bảng map contractor↔user + lọc ở list/summary.

---

## 9. Lộ trình

Mỗi slice: `fmt → check → clippy → test` (+ smoke khi chạm DB), cập nhật
`docs/api-contract.md` (§3.2b/§3.3b + bảng §6 + trạng thái đã phục vụ) và
`docs/rust-cutover-matrix.md` **trong cùng commit**; cập nhật số test ở `README` + `AGENTS.md`.
Rollback = tắt `WMS_WRITE_MODULES` của module liên quan.

### P0 — chặn lỗi/mất dữ liệu (2–3 ngày, **không migration**)

| # | Việc | File chính | Xong khi |
|---|---|---|---|
| P0-1 | `upsert_report`: upsert trước, chỉ xoá link thừa; không xoá khi thiếu `report_no` | `wms-server/src/data_control.rs` | test cho 4 cột ngày/ghi chú: link còn, giá trị đổi |
| P0-2 | Đóng băng 10 ô request: bỏ `qc_request_field`/`ndt_request_field` khỏi đường ghi, trả 400 `fieldErrors`; xoá `update_qc_requests` + `update_ndt_request` | `data_control.rs`, `wms-desktop/src/data_control.rs`, `wms-desktop/src/qc_grid.rs` | không còn đường ghi vào `qc_inspection`/`qc_ndt_request` từ lưới; test `editable()` |
| P0-3 | `latest_report` so sánh `NaiveDate` | `wms-server/src/qc_grid.rs` | test với `dd/MM/yyyy` chọn đúng report mới nhất |
| P0-4 | `open_holds` tính cả hold Spool (dùng cùng biểu thức resolve của `hold.rs`) | `wms-server/src/qc_data.rs` | joint trong spool đang hold ⇒ `Error Info` có `Open hold`, `Status` ≠ `Completed` |
| P0-5 | Bỏ `reason` khỏi `DataControlPatch` + contract | `wms-contract/src/data_control.rs`, docs | không còn trường chết |
| P0-6 | Docs: §3.2b (dòng 645–646), D27/D28, §6 | `docs/api-contract.md` | `scripts/check-baseline.py` xanh |

Gate P0: `cargo test --workspace`, `verify-api.py`, không đổi schema.

### P1 — chuẩn hoá mapping (3–4 tuần)

| Slice | Nội dung | Migration |
|---|---|---|
| P1a ✅ | `joint` + `spool` + trigger tồn tại + queue mồ côi (`GET /qc/orphan-joints`) + đồng bộ danh mục từ weld map (0039). *Khác plan:* biểu thức resolve spool giữ ở SQL nhưng chỉ còn một dạng, dùng bởi `hold.rs`/`approval.rs`/`qc_data`; không tách `spool_joints` thuần vì input là cả bảng weld map, tách ra sẽ phải nạp toàn bộ vào Rust | 0026/0039 |
| P1b ✅ | `joint_ndt_requirement` + backfill theo §3.3 + **một parser duy nhất** (`wms_core::quality::required_methods`; LAM closes on UT) + trigger `0039` đồng bộ mọi writer + `needs_review` (sửa ô nguồn = duyệt) | 0027/0039 |
| P1c ✅ | `inspector_user_id` + backfill + bỏ cột text khi import (parser blank + warning "inspector là tài khoản đang import"); request/result ghi FK theo tài khoản thao tác | 0028 |
| P1d ✅ | Amend 2 bước + `qc_report_number` (cross-type 23505→422, 0038) + 4 luật chặn; test DB: proposer không tự apply, repair mở chặn, job Approved chặn, reportNo trùng 422 | 0029/0038 |
| P1e ✅ | `completion` + `data_issues` về một nguồn luật (Fit-up/Visual/PWHT/MTAG/repair/hold spool) trong `wms-core`; Data Control dùng, không còn luật thứ hai | — |
| P1f ✅ | Đổi tên cột + guard con trỏ hai chiều + whitelist `ndt_request_id` | 0030 |
| P1g ✅ | `wps_no` FK `wps_revision` (0036); thống nhất không gian `report_no`; `attempt_no` (0034) | 0034/0036 |
| P1h ✅ | Role `ndt-contractor` (+ lọc phạm vi request theo `issued_to_user_id`, 0035) | 0032/0035 |

Gate P1: migration chạy trên DB clone + đối soát trước/sau (số joint, inspection, result, defect,
report, requirement); test luật thuần phủ mọi nhánh; `wms-qc-smoke` + `wms-qc-import-smoke`.

### P2 — import/export thành đường nhập nhanh (2–3 tuần)

| Slice | Nội dung | Migration |
|---|---|---|
| P2-1 ✅ | `GET /data-control:export` (+ `template`) | — |
| P2-2 ✅ | `POST /data-control:import` (metadata-only, dry-run, `rowErrors` cho evidence) | 0031 |
| P2-3 ✅ | `PATCH /data-control/rows:batch` | — |
| P2-4 ✅ | Sửa QC import (§7.2) + `qc_import_batch` + raw rows; `qc/inspections:export` ghi `export_log` khi template=false; bỏ đọc trùng sheet | 0031 |
| P2-5 ✅ | Chunk 200: QC, Data Control, joint-stages, weld-map source rows; materials/drawings dùng UPDATE…FROM VALUES + INSERT…ON CONFLICT DO NOTHING (200 dòng/statement); certificates insert theo chunk (update theo id vẫn 1 dòng); weld-map field updates gộp 1 UPDATE/dòng | — |
| P2-6 ⏸ | Sheet `Amendments` (tuỳ chọn) — **hoãn có chủ đích**: amend đã có đường API + màn duyệt; thêm sheet thứ ba làm file nhà thầu đang lưu hành phình to mà không có yêu cầu từ khách | — |

Gate P2: test round-trip (export → sửa → import → đọc lại khớp); smoke mới `wms-data-control-import-smoke`;
`verify-api.py` đếm đúng operation mới.

### P3 — vận hành (1 tuần)

> **Đã làm (05/12/2026):** read model `qc_data` cache theo project (Arc), invalidate sau MỌI request ghi + ngay trước lần load trả response của PATCH; đo trên dev: `data-control` first 138.9ms → second 38.5ms → third 61.9ms. `project.timezone` (IANA, mặc định `Asia/Ho_Chi_Minh`, migration 0037) có trong `ProjectSummary`; Data Control (qcTime/qcDate/modifiedDate/entry date) và dashboard/today dùng TZ dự án; certificate/task company-wide dùng UTC. Test: cùng instant `2026-12-04T20:30Z` render `05/12/2026 03:30` ở VN và `04/12/2026 20:30` ở UTC.

- ✅ Change feed + `cache_keys` cho `qc_ndt_request`, `report_document`, `report_document_joint`,
  `qc_inspection_result_amendment`, `joint`, `spool`, `joint_ndt_requirement`, `qc_import_batch`.
- ✅ Audit `data_control` có `before` thật + `operation_id`; audit import per-row có identity joint
  (`qc_import_batch`/`qc_import_source_row` + audit `Imported`).
- ✅ Manager: thống kê đọc `qc_inspection_result` (không còn `ndt_result`/`weld_event`); bộ lọc audit có `qc_*` + `data_control`.
- ✅ Seed Data Control riêng: `scripts/seed-data-control-sample.py` — metadata 104 cột + chứng từ
  Fit-up/Visual/UT/RT + RT Reject + hold spool, idempotent theo `reportNo` (re-run in `skipped`).
  Vòng **repair → re-exam** chỉ chạy được khi dự án có bộ ba welder + certificate + WPS revision đủ
  điều kiện tại ngày sửa (cổng qualification của `POST /qc/inspections/{id}/repairs`); `SAMPLE-20261130`
  chưa có WPS (server cũng chưa có route WPS), nên script báo `skipped repair` + hướng dẫn thay vì tạo
  dữ liệu giả. Bổ sung WPS/cert mẫu là việc riêng của module WPS, không chặn export/import 104 cột.
- ✅ Chuẩn hoá TZ: read model + ngày mặc định của import/report dùng UTC; hiển thị theo `project.timezone`.

### P4 — dọn + tài liệu (2–3 ngày)

- `0033_qc_legacy_deprecate.sql` + docs.
- Cập nhật `docs/qc-data-control-assessment-plan.md` (QC-3/QC-4/QC-5), `api-contract.md`,
  `rust-cutover-matrix.md`.

**Ước lượng:** ~7–9 tuần cho một người. QC chưa production cutover ⇒ P1 vẫn rẻ.

---

## 10. Rủi ro và cách giảm

| Rủi ro | Mức | Giảm thiểu |
|---|---|---|
| Amend phá vỡ "append-only" và snapshot đã approve | Cao | 2 bước + chặn self-approve; chặn apply khi job `Approved`; test hồi quy snapshot |
| Chuẩn hoá `1`→100 làm sai dữ liệu cũ | Cao | `needs_review` + kiểm tra chéo `length_ndt == length`; không ghi đè khi chưa duyệt |
| `inspector` FK làm hỏng file nhà thầu đang lưu hành | Trung bình | Không đổi header; bỏ qua cột text + warning; nhà thầu có tài khoản riêng |
| Thêm `joint` làm lệch read model/cache | Trung bình | Không thêm `joint_id` vào bảng QC; chỉ thêm trigger tồn tại + queue |
| Sửa `upsert_report` làm lộ dữ liệu cũ | Trung bình | Test cho cả 4 cột ngày/ghi chú + giữ `created_at` của link |
| Một DB cho mọi dự án → một dự án lớn làm chậm dự án khác | Trung bình | Index theo `(project_id, …)` đã có; đo `qc_data::load` trên dự án lớn; cân nhắc cache read model theo project |
| Import Data Control ghi đè nhầm | Cao | Chỉ cột file mang; so `version`; dry-run; `rowErrors` cho evidence; audit before/after |
| Nhà thầu thấy dữ liệu ngoài phạm vi | Trung bình | Slice lọc theo nhà thầu (P1c+); tạm thời ghi rõ trong UI + docs |
| Đổi tên cột làm hỏng SQL cũ | Thấp | `RENAME COLUMN` + tìm toàn bộ call site; test integration `qc_service` |

---

## 11. Checklist nghiệm thu

- [x] Không còn đường ghi nào từ lưới vào `qc_inspection`/`qc_ndt_request`.
- [x] Sửa `summaryReportDate`/`summaryRemark`/`irnReportDate`/`laminationReportDate` **không** mất link.
- [x] `qc-grid/ndt` chọn đúng report mới nhất với ngày `dd/MM/yyyy`.
- [x] Hold Spool hiện trong `Error Info` và chặn `Completed`.
- [x] `joint`/`spool` backfill khớp số dòng; joint mồ côi nằm trong queue (`GET /qc/orphan-joints`), không bị tạo giả.
- [x] `joint_ndt_requirement` khớp dữ liệu cũ (migration `0039` re-derive; dòng `needs_review` giữ nguyên
  cho người sửa ô nguồn — sửa về số hợp lệ thì cờ tự về 0, không có cờ thứ hai phải duyệt tay).
- [x] Một parser phần trăm duy nhất (`wms_core::quality::required_methods`); Data Control, QC summary,
  NDT request và Weld Summary cho cùng kết quả trên dữ liệu cũ và mới.
- [x] `inspector_user_id` luôn có giá trị (ghi theo tài khoản thao tác; import bỏ cột text + warning);
  `ndtTechnician`/`visualInspector` đọc từ FK.
- [x] Amend: tự duyệt bị chặn; job `Approved` bị chặn; repair mở bị chặn; `report_no` trùng → 422.
- [x] Snapshot của job đã approve **không đổi** sau khi amend được apply.
- [x] `data-control:export` xuất đúng 104 header; `template` upload nguyên vẹn bị 422.
- [x] `data-control:import` từ chối cột evidence bằng `rowErrors`; dry-run không ghi.
- [x] Round-trip export → sửa → import → đọc lại khớp từng ô metadata (test DB `import_write`).
- [x] Mọi import ghi `qc_import_batch` + raw row; chunk 200; 1000 dòng đạt mốc đã ghi.
- [x] `export_log` được ghi cho `qc/inspections:export` và `data-control:export`.
- [x] Change feed + cache invalidation phủ đủ 7 entity mới (thực tế 8, thêm `qc_import_batch`).
- [x] Manager thống kê đọc `qc_*`; audit lọc được `qc_*`/`data_control`.
- [x] `Status` và `Error Info` không còn mâu thuẫn trên cùng một dòng.
- [x] `scripts/check-baseline.py`, `verify-api.py` (98 path / 132 operation), fmt/check/clippy/deny/test
  (654 PASS), `verify-qc-data-control.py` và 3 smoke QC đều xanh ngày 05/12/2026.

---

## 12. Việc còn treo (không chặn P0/P1)

1. ~~Năm cột chưa có nguồn~~ — **đã xử lý**: `ndtByLength` → `length_ndt`, `defectTypeLength` → defect `length`;
   3 cột lamination giữ trống có chủ đích (chưa có module).
2. ~~`dupCopy`~~ — giữ `"0"`; workbook khách dùng ô này như marker thủ công, không có nguồn nghiệp vụ.
3. ~~Lọc phạm vi theo nhà thầu~~ — **đã làm**: `qc_ndt_request.issued_to_user_id`; list inspection lọc theo tài khoản tạo hoặc request do họ phát hành khi role là `ndt-contractor`.
4. ~~`attempt_no`~~ — **đã làm**: migration `0034`, unique `(joint, method, attempt)`, guard append-only.
5. ~~Cột `defectId`~~ — **đóng**: `qc_inspection_defect.id` là surrogate id bất biến, không có mã lỗi nghiệp vụ trong nguồn khách; workbook giữ id ổn định, không sinh mã thứ hai.
6. **Sheet `Amendments` (P2-6)** — hoãn có chủ đích: amend đã có đường API + màn duyệt; thêm sheet thứ ba
   làm file nhà thầu đang lưu hành phình ra mà chưa có yêu cầu từ khách. Không ảnh hưởng 104 cột.
7. **Vòng repair mẫu trong seed** — cần bộ ba welder + certificate + WPS revision đủ điều kiện; dự án
   `SAMPLE-20261130` chưa có WPS và server chưa có route WPS. Script báo `skipped repair` + hướng dẫn.
   Khi module WPS có route, seed chỉ cần thêm bước tạo WPS revision rồi truyền 3 id — không đổi script khác.
