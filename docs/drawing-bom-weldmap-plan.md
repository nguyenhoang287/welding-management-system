# Wave 2M — Drawing List · Bill of Material · Weld Map

> Ba mô-đun **độc lập**: dựng đủ để dùng thật (luật, API, màn hình trên cả browser
> lẫn desktop), nhưng **chưa liên kết gì giữa chúng** — không bảng nối, không
> matcher, không truy xuất chéo. Đó là yêu cầu của người dùng (25/10/2026), và nó
> khớp cách chia việc của plan chính: liên kết là việc riêng, làm sau khi ba nền
> đã chắc.

## 0. Phát hiện khi khảo sát — nền đã có sẵn nhiều hơn tưởng

| Thứ | Trạng thái | Ghi chú |
|---|---|---|
| Bảng DB | **đủ, không cần migration mới** | `drawing`, `weld_map_row`, `qac_import_batch`, `qac_source_row`, `material_item` đều nằm trong 47 bảng Wave 0 (`0001_initial.sql`) |
| Luật Weld Map | **đã có, verbatim từ app cũ** | `WMS.Domain/ProjectControl/`: `WeldMapFields` (34 cột), `WeldMapParser.Parse(ExcelGrid, WeldMapSettings)`, `WeldMapImportPlanner.Plan` (merge theo identity), `WeldMapIdentity` |
| Luật import QAC | **đã có** | `QacDatasetKinds` (`BOM`, `WeldMap`), `QacImportData`, `QacDatasetDefaults` |
| Luật liên kết BOM↔WeldMap | **đã có nhưng CẤM ĐỤNG wave này** | `QacLinkMatcher` — đây chính là phần "liên kết" người dùng muốn để sau |
| API contract | **đã chốt endpoint từng nhóm** | api-contract §3.4 (drawing + weld map + qac batch), §3.5 (materials) |
| Đọc Excel server-side | **đã có** (W1-10) | `ExcelReader.LoadGrid` trả `ExcelGrid` — đúng kiểu `WeldMapParser` ăn vào |
| Endpoint `project` | **CHƯA TỒN TẠI — đây là lỗ hổng chặn** | contract chỉ có `GET /api/v1/projects` (danh sách theo quyền); không có POST tạo dự án. Mà `drawing`/`material_item`/`qac_import_batch` đều `project_id NOT NULL` ⇒ không có dự án thì ba mô-đun không ghi được dòng nào |

## 1. Phạm vi — "chưa liên kết" viết thành danh sách cấm

**Gồm:**

- **Drawing List** — sổ bản vẽ: CRUD `drawing`, lọc theo số/rev/status, vòng đời
  `Current → Superseded` (chuỗi `supersedes_id` là quan hệ **nội bộ bảng drawing**,
  không phải liên kết giữa ba mô-đun — bỏ nó thì sổ bản vẽ mất nghĩa).
- **Bill of Material** — sổ vật tư có vòng đời heat/MTC: CRUD `material_item`,
  lọc theo heat/spec/supplier.
- **Weld Map** — dữ liệu **hình thức import**: `weld_map_row` sinh ra từ lô import
  (`qac_import_batch` + snapshot `qac_source_row`), duyệt theo lô và theo bản vẽ.
  Bảng này không có CRUD tay theo thiết kế (mô hình A, `batch_id NOT NULL`).

**Không đụng (danh sách cấm, có grep kiểm chứng ở cổng):**

| Bỏ qua | Vì sao |
|---|---|
| `item_drawing` | bảng nối drawing↔item — chính là liên kết |
| `material_allocation` | bảng nối material↔item — chính là liên kết |
| `material_issue` | sổ cấp phát gắn `item_id NOT NULL` — lệ thuộc item |
| `QacLinkMatcher` + mọi lời gọi nó | linker BOM↔WeldMap — liên kết |
| `item`, `weld_event` | trục sản xuất — mô-đun khác của Wave 2 (W2-05) |
| upload blob (W2-13) | `file_rel`/`fileBlobSha256`/`mtcBlobSha256` nhận giá trị qua API nhưng **chưa có màn upload**; cột để trống, không chặn |
| `weld-map:export` điền template khách | lệ thuộc hạ tầng template (W2-12); wave này chỉ nhập và duyệt |

## 2. Quyết định kèm sẵn (không hỏi lại lúc làm)

1. **`supplier_id` trong BOM được dùng** — Suppliers là mô-đun Wave 1 đã chạy,
   chọn nhà cung cấp trong form BOM là dùng thứ đã có, không phải liên kết mới.
2. **Mọi luật mới nằm `WMS.Domain`** theo kiến trúc: `DrawingRules.Validate`
   (số/rev không trống, status hợp lệ, `supersedes_id` không tự trỏ, không tạo
   chu trình), `MaterialRules.Validate` (heat không trống, `qty ≥ 0` khi có,
   unit từ danh sách). Đây là phần sớm của W2-01 trong plan chính — làm đúng
   chỗ, plan chính cập nhật status khi xong.
3. **Import Weld Map = MỘT transaction**: ghi `qac_import_batch` + toàn bộ
   `qac_source_row` (snapshot nguyên văn) + `weld_map_row` theo plan của
   `WeldMapImportPlanner` (thêm mới / merge theo `idx_weld_map_identity`).
   Lô hỏng giữa chừng ⇒ rollback toàn bộ, `import_failed` (§1.6).
4. **Chọn dự án ở appbar**: `ProjectState` (service RCL) + một select cạnh
   brand, hiện trên ba màn project-scoped; dự án đang chọn lưu bằng
   `IPlatform` (browser localStorage / desktop DPAPI file) — đúng hạ tầng W2D-03.
5. **Phân quyền theo pattern sẵn**: đọc = mọi role có `project_access`; ghi =
   `Operator` trở lên qua `AccessGate.Ensure`; tạo dự án = `Admin`
   (`ManageUsers` cũng cấp quyền qua màn Users có sẵn).

## 3. Việc

| Mã | Việc | File chính | Xong khi |
|---|---|---|---|
| W2M-00 | **Project tối thiểu** — `GET /api/v1/projects` (theo quyền, đã có contract), `POST /api/v1/projects` + `PATCH /api/v1/projects/{code}` (Admin) — **bổ sung contract** một bảng nhỏ; `ProjectRepository` | `src/WMS.Server/Endpoints/ProjectsEndpoints.cs`, `Data/Repositories/ProjectRepository.cs`, api-contract §3.1 bis | Admin tạo dự án qua API, cấp quyền qua màn Users có sẵn, `GET` trả đúng dự án được phép; test HTTP xanh |
| W2M-01 | **Luật + API Drawing** | `src/WMS.Domain/ProjectControl/DrawingRules.cs`, `Endpoints/DrawingsEndpoints.cs`, `Data/Repositories/DrawingRepository.cs` | đủ endpoint §3.4 trừ `item_drawing`: list (lọc `number`/`status`/`q=`), GET/POST/PATCH/DELETE mang `version`; trùng `(number, revision)` ⇒ 422; test tích hợp + test luật |
| W2M-02 | **Màn Drawing List** | `src/WMS.Web.UI/Pages/Drawings.razor` | bảng dày theo design system + chip status + dialog thêm/sửa/xoá + filter; chạy thật trên browser **và** desktop (cùng RCL); gate `verify-web.py` xanh |
| W2M-03 | **Luật + API BOM** | `src/WMS.Domain/Materials/MaterialRules.cs`, `Endpoints/MaterialsEndpoints.cs`, `Data/Repositories/MaterialItemRepository.cs` | đủ endpoint §3.5 trừ `allocations` + `:import`: list (lọc `heatNo`/`grade`/`supplierId`/`q=`), GET/POST/PATCH/DELETE mang `version`; trùng heat ⇒ 422; chọn supplier từ API có sẵn |
| W2M-04 | **Màn BOM** | `src/WMS.Web.UI/Pages/Materials.razor` | như W2M-02: bảng dày, chip theo vòng đời MTC, filter heat/spec/supplier |
| W2M-05 | **API Weld Map (import + duyệt)** | `src/WMS.Server/Features/WeldMapImport/WeldMapImportService.cs`, `Endpoints/WeldMapEndpoints.cs` | `POST …/weld-map-rows:import` nhận file → `ExcelReader.LoadGrid` → `WeldMapParser` → `WeldMapImportPlanner` → ghi 1 tx (batch + source rows + rows merge theo identity); `GET …/weld-map-rows` (lọc drawingNo/jointNo, page); `GET …/qac-batches` + rows; file hỏng ⇒ `import_failed`, DB sạch không lô dở |
| W2M-06 | **Màn Weld Map** | `src/WMS.Web.UI/Pages/WeldMap.razor` | lịch sử lô (nguồn, số dòng, thời điểm) + bảng dòng 34 cột cuộn ngang, dialog import kéo-thả file; hiển thị đúng dòng lạ trong `extraJson` |
| W2M-07 | **Cổng Wave 2M** | — | §4 dưới đây |

Thứ tự: W2M-00 phải xong trước (mọi thứ ghi cần dự án). Sau đó 01→02 và 03→04
là hai cặp độc lập; 05→06 phụ thuộc 00 và đọc `WeldMapSettings` mặc định
(`QacDatasetDefaults`), không phụ thuộc 01/03 — có thể làm song song.

## 4. Cổng Wave 2M (bàn giao được khi)

1. **Ba màn chạy thật** trên browser và app desktop với server + PostgreSQL thật:
   tạo dự án → vào Drawing List thêm bản vẽ (trùng số+rev bị từ chối) → vào BOM
   thêm heat (trùng heat bị từ chối) → vào Weld Map import một file Excel khách
   thật, lô hiện lên, merge lô lần hai đúng plan (dòng mới/thêm chỗ không nhân đôi).
2. **Không liên kết**: `grep -rn "item_drawing\|material_allocation\|material_issue\|QacLinkMatcher" src/`
   (trừ migration + test schema) ⇒ 0 nơi gọi.
3. Test toàn solution xanh; CI 3 job xanh.
4. Gate browser `verify-web.py` + `verify-signin.py` không hồi quy; thêm hai màn
   mới vào danh sách trang của verify-web.

## 5. Rủi ro đã thấy trước

| Rủi | Cách xử |
|---|---|
| File Excel khách 34 cột, cột lạ | `WeldMapParser` đã giữ nguyên văn vào `extra_json` — màn hình hiển thị phần tử lạ, không mất dữ liệu |
| Lô import lớn chậm | import là 1 tx, báo `import_failed` sớm; điểm nghẽn đo rồi mới tối ưu (chưa thấy trong dữ liệu thật) |
| `supersedes_id` tạo chu trình | `DrawingRules` chặn tại validate — test luật có ca tự trỏ và ca vòng 2 bước |
| Thiếu endpoint tạo dự án trong contract | W2M-00 bổ sung bảng endpoint vào api-contract (cùng cách Wave 1 đã bổ sung `idempotency_key_reuse`) |

## 6. Không làm trong wave này (nhắc lại)

Liên kết giữa ba mô-đun (`QacLinkMatcher`, `item_drawing`, `material_allocation`) ·
blob upload/preview (W2-13) · export điền template khách (W2-12) · `material_issue`
sổ cấp phát (W2-08) · mọi nhóm Wave 2 khác.
