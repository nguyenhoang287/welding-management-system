# Weld Map ba phân vùng — Weld Map · Weld Production Control · Weld Summary

**Ngày:** 02/12/2026 (bản 2 — sau khi chốt 5 điểm)
**Trạng thái:** S1 – S4 **đã triển khai 02/12/2026** (migration 0023 + 0024, luật suy dẫn, `/weld-summary`, 3 nav, Request NDT, báo cáo 3 format, board 7 bước trên cả hai màn)
**Phạm vi:** `joint_stage_event`, `qc_inspection`, ba màn hình trong desktop
**Ngoài phạm vi:** nhóm endpoint contract-only `item` / `ndt_result` / `assignment`, blob store

---

## 0. Tóm tắt

Ba mục nav riêng, **một sổ sự kiện**, **bảy bước**:

| Mục nav | Vai trò | Ghi/đọc |
|---|---|---|
| **Weld Map** | Sổ weld map gốc + nơi Construction chọn mối hàn và đẩy vào sản xuất | Import, chọn lô, `Submit(Cutting)` |
| **Weld Production Control** | Bảng điều khiển sản xuất: Construction gửi bước, QC ACC/REJ, hàng chờ NDT | `Submit` / `Passed` / `Failed` |
| **Weld Summary** | Sổ tổng hợp một dòng/mối hàn: weld map + 7 bước + QC + NDT | Chỉ đọc, xuất báo cáo |

Nguyên tắc: **ACC mới chuyển bước. REJ lùi về bước trước** (riêng Visual thì kiểm lại chính
Visual) — bước bị trả phải làm/kiểm lại rồi mới tiến. Không lưu trạng thái pipeline ở đâu khác.

---

## 1. Hiện trạng (đo trên HEAD)

| Năng lực | Đã có | Thiếu cho luồng này |
|---|---|---|
| Pipeline | 6 bước `Cutting Dimension FitUp Welding Visual NDT`; `status ∈ {Passed, Failed}`; append-only | Thiếu **Dim After Welding** (bước 7); thiếu `Submitted`; không phân biệt người gửi / người chấm |
| Weld Map | 34 cột, import batch, filter, settings | Chưa có chọn lô → đẩy vào sản xuất |
| QC | 18 endpoint: inspection/result/defect/repair/hold, summary, import/export | Verdict QC chưa nối pipeline; chưa có hàng chờ NDT; **PAUT bị bỏ** |
| NDT | `qc_inspection` method RT/UT/MT/PT/PMI | Chưa có Request NDT; chưa có import báo cáo → verdict |
| UI | Production, Weld Map, QC | Chưa có 3 mục nav; chưa có board hai phía |
| Quyền | `production.edit` dùng chung | Chưa tách `production.submit` / `production.judge` |

Số đo: **109 operation**, **83 contract-only**, **584 test**, **22 migration**, **18 dòng**
`joint_stage_event` trên DB dev 5433.

---

## 2. Mô hình nghiệp vụ

### 2.1 Ba mục nav

**1. Weld Map — đầu vào.**
Lưới 34 cột như hiện tại + import + filter. Thêm chọn nhiều dòng → **Bắt đầu gia công**
(gửi `Cutting` cho cả lô). Đây là "thông tin Construction đưa vào hệ thống".

**2. Weld Production Control — bảng điều khiển.**
Một board, hai chế độ nhìn theo quyền:
- Construction: **Cần làm · Chờ QC · Được phép hàn · Bị trả**.
- QC: **Hộp thư · Hàng chờ NDT · Hold · Bằng chứng**.
- Nút hiện theo quyền: Construction thấy **Gửi bước**, QC thấy **ACC / REJ**.

**3. Weld Summary — sổ tổng hợp.**
Một dòng/mối hàn: 34 cột rút gọn + 7 bước + kết quả QC theo method + Request/Report NDT.
Chỉ đọc; xuất `xlsx/pdf/docx`; bấm dòng mở drawer timeline + bằng chứng.

### 2.2 Bảy bước (đã chốt)

| # | Mã lưu | Hiển thị | Ai gửi | QC chấm | ACC → |
|---|---|---|---|---|---|
| 1 | `Cutting` | Cutting | Construction | Có | Dim Before Welding |
| 2 | `Dimension` | **Dim Before Welding** | QC | tự | Fit-up |
| 3 | `FitUp` | Fit-up | Construction | Có | Welding (**được phép hàn**) |
| 4 | `Welding` | Welding (+ tự visual) | Construction | **Không** | Visual (tự động) |
| 5 | `Visual` | Visual | QC | tự | NDT |
| 6 | `NDT` | NDT | QC | tự | Dim After Welding |
| 7 | `DimensionAfterWelding` | **Dim After Welding** | QC | tự | Done |

- **Dim Before Welding** và **Dim After Welding** đều là bước QC tự kiểm, tự ghi — đúng câu
  "phải đều được QC xác nhận rồi mới chuyển bước".
- **Welding** không có ACC riêng: Construction hàn + tự visual xong, bấm chuyển bước
  (`Submit(Welding)`); hệ thống tự đưa sang `Visual` cho QC. Nếu muốn Welding có ACC riêng,
  thêm một dòng vào catalogue — không đổi dữ liệu.
- Mã lưu `Dimension` giữ nguyên để không phá 18 dòng cũ và file import; chỉ **nhãn hiển thị**
  đổi thành "Dim Before Welding". Mã mới `DimensionAfterWelding` là giá trị mới.

### 2.3 ACC và REJ

```
(Chưa làm) --Submit--> (Chờ QC) --ACC--> (Đạt) --tự sang bước kế-->
                          |
                          +--REJ--> về bước trước --> làm/kiểm lại --> quay lại bước bị REJ
```

- **ACC** là thứ duy nhất đẩy mối hàn sang bước kế.
- **REJ** đưa mối hàn về `rework_target` (bước trước), trừ **Visual giữ nguyên Visual**.

| REJ tại | Về bước | Ai làm lại |
|---|---|---|
| Cutting | Cutting (không có bước trước) | Construction |
| Dim Before Welding | Cutting | Construction |
| FitUp | Dim Before Welding | QC kiểm lại, rồi Construction làm lại FitUp |
| Visual | **Visual** (giữ nguyên) | QC kiểm lại |
| NDT | Visual | QC kiểm lại, rồi QC test lại NDT |
| Dim After Welding | NDT | QC kiểm lại, rồi QC kiểm lại Dim After |

- Sau khi bước trước được làm/kiểm lại và **Passed**, mối hàn quay lại đúng bước bị REJ để
  làm/kiểm lại lần nữa, rồi mới tiến. Nói cách khác: REJ mở lại **cả bước trước lẫn bước bị trả**.
- **Visual là ngoại lệ**: sửa mối hàn là bằng chứng `qc_repair`, không mở lại Welding;
  QC kiểm Visual lại.
- `rework_target` là **CODE** trong `wms-core`; đổi luật = đổi một hàm, không migration.

### 2.4 Ai được bấm gì

| Hành động | Quyền | Vai trò seed |
|---|---|---|
| Xem board / Weld Summary | `production.view` | mọi thành viên |
| Gửi bước (`Submit`) | `production.submit` **(mới)** | project-manager, engineer, operator-legacy |
| ACC / REJ | `production.judge` **(mới)** | project-manager, qc |
| Tạo / xuất Request NDT | `quality.edit` | project-manager, engineer, qc |
| Nhập báo cáo NDT + ghi verdict | `quality.edit` **và** `production.judge` | project-manager, qc |

Hai phe là **hai tài khoản/role khác nhau** (đã chốt #4). Không cần maker-checker theo người
cho verdict bước; quyền đã tách. Hold/release giữ maker-checker cũ.

`production.edit` thành **reserved** (không còn trao quyền); dữ liệu gán cũ giữ nguyên
nhưng vô hiệu. Thêm hai key mới vào catalogue `wms-core`, catalogue manager và seed migration.

---

## 3. Mô hình dữ liệu

### 3.1 Migration 0023 — bảy bước + `Submitted`

```sql
ALTER TABLE joint_stage_event DROP CONSTRAINT joint_stage_event_status_check;
ALTER TABLE joint_stage_event ADD CONSTRAINT joint_stage_event_status_check
    CHECK (status IN ('Submitted', 'Passed', 'Failed'));

ALTER TABLE joint_stage_event DROP CONSTRAINT joint_stage_event_stage_check;
ALTER TABLE joint_stage_event ADD CONSTRAINT joint_stage_event_stage_check
    CHECK (stage IN ('Cutting','Dimension','FitUp','Welding','Visual','NDT',
                     'DimensionAfterWelding'));
```

- Không thêm cột: `created_by` là người gửi (Construction) hoặc người chấm (QC);
  `notes` là lý do REJ.
- 18 dòng cũ giữ nguyên nghĩa.
- Cùng migration: gán `production.submit` / `production.judge` cho vai trò seed.

### 3.2 Suy dẫn (hàm thuần trong `wms-core`)

```
state(stage)     = sự kiện mới nhất: NotStarted | Submitted | Passed | Failed
effective(stage) = Passed nếu (!judged(stage) && state == Submitted)
                   ngược lại state
frontier         = bước ĐẦU TIÊN có effective != Passed
nếu không có frontier -> Done

nếu effective(frontier) == Submitted:
    current = frontier; holder = Qc

nếu effective(frontier) == Failed:
    target = rework_target(frontier)          // bước trước; Visual giữ chính nó
    nếu target == frontier:
        current = frontier; holder = owner(frontier); rework = true
    ngược lại nếu id_mới_nhất(target) > id_mới_nhất(frontier):
        current = frontier; holder = owner(frontier); rework = true
    ngược lại:
        current = target; holder = owner(target); rework = true

nếu effective(frontier) == NotStarted:
    current = frontier; holder = owner(frontier)
```

`owner`: Cutting/FitUp/Welding = Construction; Dimension/Visual/NDT/DimensionAfterWelding = QC.
`judged`: mọi bước trừ Welding.
`rework_target`: Cutting→Cutting, Dimension→Cutting, FitUp→Dimension, Welding→FitUp,
Visual→Visual, NDT→Visual, DimensionAfterWelding→NDT.

### 3.3 Luật ghi

```
can_submit(stage) = current == stage && holder == Construction && owner(stage) == Construction
can_judge(stage)  = current == stage && holder == Qc && judged(stage)
```

- Construction không ACC/REJ; QC không Submit thay Construction.
- Vi phạm ⇒ `422 rejected_by_rule`; mối hàn lạ ⇒ `404`; thiếu quyền ⇒ `403`.

### 3.4 NDT request — header riêng (migration 0024)

```sql
CREATE TABLE IF NOT EXISTS qc_ndt_request (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    request_no    TEXT NOT NULL,
    request_date  DATE NOT NULL,
    issued_to     TEXT,
    notes         TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by    BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX ... ON qc_ndt_request (project_id, request_no);

ALTER TABLE qc_inspection ADD COLUMN IF NOT EXISTS ndt_request_id BIGINT
    REFERENCES qc_ndt_request(id);
```

- Request = header + các dòng `qc_inspection` `Pending` (mỗi joint × method bắt buộc).
- Kết quả vẫn là `qc_inspection_result` append-only.
- File xuất Request **chính là file import**: nhà thầu điền cột kết quả rồi trả lại.

### 3.5 Weld Summary — read model

Một endpoint đọc, **3–4 query/trang** (không N+1):

1. Trang `weld_map_row` mới nhất theo natural key (lọc drawing/bước/người giữ/q).
2. Toàn bộ `joint_stage_event` của các mối hàn trong trang.
3. Toàn bộ `qc_inspection` + result của các mối hàn trong trang.
4. Hold đang mở (joint/spool) của các mối hàn trong trang.

Cộng dồn trong Rust, trả `WeldSummaryRowDto`. Xuất báo cáo dùng lại `reports.rs` +
`production_report.rs` (7 cột bước).

---

## 4. API

| Method | Path | Quyền | Ghi chú |
|---|---|---|---|
| POST | `/joint-production:record` | theo `status` | `Submitted` ⇒ `production.submit`; `Passed/Failed` ⇒ `production.judge`. Giữ path cũ, không thêm loại outbox |
| POST | `/joint-production:submit-batch` | `production.submit` | chọn lô → một transaction, trả `{submitted, skipped[]}` |
| GET | `/joint-production?holder=Construction\|Qc` | `production.view` | thêm filter người giữ |
| GET | `/weld-summary` | `production.view` | read model §3.5 |
| POST | `/ndt-requests` | `quality.edit` | tạo header + inspection `Pending` theo % weld map |
| GET | `/ndt-requests/{id}:export` | `quality.view` | `format=xlsx\|pdf`; ghi `export_log` |
| POST | `/ndt-requests/{id}:apply` | `quality.edit` + `production.judge` | suy verdict NDT, ghi `Passed/Failed(NDT)` |

- Mọi POST có `Idempotency-Key`, audit trong cùng transaction.
- Route mới nằm trong module ghi `production` / `qc` ⇒ tắt bằng `WMS_WRITE_MODULES`.
- `/openapi/v1.json` tự nhận route mới; `verify-api.py` probe được ngay.

---

## 5. UI

### 5.1 Nav

```
Weld Map                  ← lưới 34 cột, import, chọn lô → Bắt đầu gia công
Weld Production Control   ← board: Cần làm · Chờ QC · Được phép hàn · Bị trả · NDT · Hold
Weld Summary              ← sổ tổng hợp + xuất báo cáo
```

Màn QC chi tiết (inspection/defect/repair) mở từ tab **Bằng chứng** của board, không còn là
mục nav riêng.

### 5.2 Board

```
Weld Production Control
[Cần làm 12] [Chờ QC 5] [Được phép hàn 3] [Bị trả 1] [NDT 14] [Hold 2]

☐ Drawing  Joint  Bước              Gửi lúc       Người gửi   Hành động
☑ WM-01    J-01   Cutting           —             —           [Gửi bước]
☑ WM-01    J-02   Fit-up            02-12 08:10   NVA         [ACC] [REJ]
```

- Gửi bước: ngày, thợ hàn (chỉ Welding), **ô "đã visual" bắt buộc** với Welding, ghi chú.
- REJ: lý do bắt buộc, mã lỗi tùy chọn. Dòng rời hộp thư QC, về đúng bước đó ở phía Construction.
- Sau ACC, dòng tự sang bước kế — optimistic bằng chính hàm suy dẫn, không đoán.

### 5.3 NDT

```
[NDT 14]
☐ Drawing  Joint  WPS    %UT  %RT  %MT  %PT  %PAUT
☑ WM-01    J-07   WPS-3  10   5    —    —    100
[Tạo Request NDT] → NDT-20261202-01 (14 dòng) [Xuất xlsx] [Xuất pdf]
[Nhập báo cáo]    → chọn .xlsx → kết quả + verdict NDT
```

---

## 6. Luồng NDT

1. **Visual ACC** ⇒ mối hàn vào hàng chờ NDT (suy dẫn).
2. **Tạo Request**: đọc % dòng weld map mới nhất → method bắt buộc
   (UT nếu UTLAM/UT > 0, MT, RT, PT, **PAUT nếu PAUT > 0** — hiện đang bị bỏ), tạo header +
   `qc_inspection` `Pending`.
3. **Xuất Request**: xlsx (file điền được) + pdf (bản ký). Header: dự án, request no, ngày,
   nhà thầu; dòng: drawing, joint, weld type, thickness, WPS, method, %, ghi chú.
4. **Nhà thầu trả báo cáo**: điền `InspectionDate, ReportNo, AcceptanceStandard,
   AcceptanceClause, Result, Inspector, Defects` vào chính file đó.
5. **Nhập báo cáo**: dùng `qc/inspections:import` (all-or-nothing, `rowErrors` theo dòng Excel).
6. **`:apply`**: mọi method bắt buộc `Accept` ⇒ `Passed(NDT)`; có `Reject/Repair/Rework`
   chưa đóng ⇒ `Failed(NDT)`; còn `Pending` ⇒ 422.
7. **Dim After Welding**: QC kiểm kích thước lần cuối, ghi `Passed` ⇒ Done.
8. **Weld Summary** cập nhật vì đọc cùng nguồn.

---

## 7. Phân kỳ

| Slice | Nội dung | Test | Rollback |
|---|---|---|---|
| **S1 ✅** | Migration 0023 (7 bước + `Submitted` + quyền); `derive_flow` / `can_submit` / `can_judge`; `:record` nhận cả ba status; `:submit-batch`; **nút Gửi bước tối thiểu trong dialog hiện có** để app không bị khoá | unit mọi nhánh; integration DB-gated 422/403/404 | tắt module `production` |
| **S2 ✅** | `/weld-summary`; 3 nav + board; worklist `holder` | read model + optimistic; 3–4 query/trang | ẩn nav |
| **S3 ✅** | Migration 0024 + `qc_ndt_request`; tạo/xuất Request; `:apply`; PAUT | import/export round-trip; verdict từ evidence | tắt module `qc` |
| **S4 ✅** | Báo cáo Weld Summary xlsx/pdf/docx; docs `api-contract` §3.2b/§3.3b; `rust-cutover-matrix` | golden report + `verify-api.py` | — |

Mỗi slice: `fmt → check → clippy → test`, cập nhật `docs/api-contract.md` trong cùng commit,
ghi số test thật.

---

## 8. Rủi ro và bẫy

| Rủi ro | Cách chặn |
|---|---|
| `JointStageStatus` khớp exhaustive ở **8 file** | `wms-contract`, `wms-core` (`lib`, `stage_import`), `wms-server` (`production`, `production_report`), `wms-desktop` (`pending`, `production`), `wms-api` — sửa hết trong S1 |
| Nhãn `Dimension` đổi thành "Dim Before Welding" làm hỏng import | Giữ `label()` = mã lưu; thêm `display_label()`; `canonical_stage` nhận **alias** "dim before welding", "dim after welding", "dimension after welding" |
| Báo cáo cũ 6 cột | `production_report` lấy `JointStage::ALL` (7) — kiểm golden xlsx/pdf/docx |
| Test cũ ghi `Passed` trực tiếp | Cập nhật theo luật mới; `stage_import` là đường backfill được ghi thẳng |
| `production.edit` đang gán cho qc | Đánh reserved; gán `production.judge` cho qc trong 0023 |
| Một endpoint hai quyền | `record` chọn key theo `status`; test 403 cho từng nhánh (Construction gửi Passed, QC gửi Submitted) |
| Cache/outbox có hai loại write trên một mối hàn | Thêm nhánh `invalidate_for` + pending type; replay giữ thứ tự Submit → ACC |
| PAUT bị bỏ ở `joint_required_methods` | Thêm PAUT vào catalogue + test |
| Weld Summary N+1 | 3–4 query/trang, test đếm query |

---

## 9. Đã chốt

1. Welding: Construction hàn + tự visual xong mới bấm chuyển bước; QC kiểm Visual.
2. Dimension có hai lần: **Dim Before Welding** (sau Cutting) và **Dim After Welding** (sau NDT),
   cả hai do QC xác nhận.
3. **Visual REJ ⇒ Visual lại**; các bước còn lại **REJ ⇒ về bước trước**.
4. Construction và QC là **hai tài khoản/role khác nhau**.
5. Ba mục nav riêng: **Weld Map · Weld Production Control · Weld Summary**.

Không còn câu hỏi treo. Bước tiếp theo: **S1** — migration 0023 (7 bước + `Submitted` + quyền)
→ hàm suy dẫn trong `wms-core` → `:submit` / `:submit-batch` / đổi luật `:record` → test.

---

## 5. Board 7 bước (cập nhật sau khi chạy thử 02/12/2026)

Khi chạy thử, cả **Weld Production Control** và **Weld Summary** mới chỉ là bảng grid các cột định danh (`PROJECTCODE`, `FACILITYCODE`, `AFCDRAWINGNO`, …) phải cuộn ngang — không trả lời được câu "mối hàn đang ở bước nào". Hai màn đã đổi sang **swimlane board** dùng chung `rust/wms-desktop/src/board.rs`:

| Thành phần | Cách đọc |
|---|---|
| Một hàng (lane) | Một `weldMapDrawingNo`, hiện số mối hàn ở đầu hàng |
| 7 cột | Đúng thứ tự `JointStage::ALL`: Cutting → Dim before → Fit-up → Welding → Visual → NDT → Dim after |
| Cột **Done** | Các mối đã Passed cả 7 bước; vẫn bấm được để ghi lại lỗi phát hiện sau NDT |
| Một thẻ | Một joint: trạng thái (Submitted/Passed/Failed/Rework/Stalled), phe giữ (Construction/QC), ngày hoạt động cuối |
| Weld Production Control | Bấm thẻ/nút mở `RecordDialog` — vẫn đi qua outbox và luật `wms_core` |
| Weld Summary | Bấm thẻ mở drawer timeline + QC evidence; lọc theo phe và theo bước; 3 nút xuất báo cáo |

Board không tự suy luận bước: caller đưa vào `wms_core::derive_flow_states`, nên thẻ trên màn hình không thể lệch ledger dù có ghi offline chờ drain.
