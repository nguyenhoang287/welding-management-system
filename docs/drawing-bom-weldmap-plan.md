> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Wave 2M — Drawing List · Bill of Material · Weld Map

> **Ghi chú 25/11/2026:** Wave 2M đã đóng; browser host đã archive vào `legacy/web/`.
> Các câu "chạy thật trên browser", `verify-web.py` và `verify-signin.py` dưới đây là
> **lịch sử nghiệm thu lúc đó** — hai script đã bị xoá, gate hiện tại là
> `scripts/verify-api.py` + `cargo test` + các smoke Rust.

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
| Tuỳ biến cột theo dự án | **nền đã có một nửa** | `weld_map_row.extra_json JSONB` (giá trị cột lạ) + 5 khối JSONB cấu hình trên `project` (`qac_settings`, `form_templates`, `weld_map`…) + luật `WeldMapSettingsRules`/`QacProjectSettingsRules`. Thiếu: `extra_json` cho `drawing`/`material_item`, khối định nghĩa bộ cột, và API + màn chỉnh |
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

### 1.5. Cột tuỳ biến theo dự án (yêu cầu 25/10/2026)

Mỗi dự án khác nhau nên người dùng phải **thêm được trường mới, bỏ được trường
không cần** trên cả ba mô-đun. Cơ chế — **giá trị và định nghĩa cột là DỮ LIỆU,
không phải schema**:

| Khái niệm | Ý nghĩa |
|---|---|
| **Cột chuẩn** | các cột cố định của bảng (`number`, `revision`, `heat_no`…). Không bao giờ bị xoá khỏi DB — chỉ **ẩn/hiện theo dự án** |
| **Cột tuỳ biến** | trường do người dùng định nghĩa: `key`, nhãn hiển thị, kiểu (`text`/`number`/`date`), thứ tự. Giá trị lưu trong `extra_json` của từng dòng |
| **"Xoá" một trường** | ẩn cột chuẩn hoặc lưu trữ cột tuỳ biến — **dữ liệu đã nhập không bao giờ mất**, vẫn nằm trong `extra_json` và trong API response |

Như vậy ba nơi lưu trữ:

1. **Định nghĩa bộ cột** → khối `field_sets` JSONB trên `project` (cùng mẫu với
   5 khối JSONB sẵn có), chỉnh qua `GET/PUT /api/v1/projects/{code}/field-sets/{entity}`
   với `entity ∈ {Drawing, Material, WeldMap}`.
2. **Giá trị dòng** → `drawing.extra_json`, `material_item.extra_json`
   (**migration 0005** — hai cột này chưa có; `weld_map_row.extra_json` đã có).
3. **Weld Map** định nghĩa cột bằng cơ chế **sẵn có** của nó — `project.weld_map`
   (`WeldMapSettings`: header, cột nhận, cột hiển thị) + `QacDatasetDefaults.Effective`;
   UI "Cột" của Weld Map là trình chỉnh `WeldMapSettings`, không phát minh cấu trúc thứ hai.

**Loại phương án ALTER TABLE theo dự án** (mỗi dự án thêm/xoá cột thật trong DB):
một database chung cho mọi dự án thì cột của dự án A làm dự án B đầy NULL, số cột
phình không kiểm soát; `WMS.Domain` là luật biên dịch kiểu hoá — không thể biết
cột sinh ra lúc runtime; migration + CI schema job + import/export đều gãy. Hệ cũ
từng sinh cột `weld_map_row` từ Bindings và bản rebuild đã cố tình bỏ cách đó
(README §6 #13: cố định 34 cột + `extra_json`). Không đi lại con đường đó.

**Giới hạn để sau (chủ ý):** lọc/sắp theo cột tuỳ biến trên list API (Postgres
JSONB làm được — cần index GIN từng trường, chỉ làm khi có dự án thật cần);
cột tuỳ biến bắt buộc (required) — v1 chỉ hiển thị và nhập.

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
   `qac_source_row` (snapshot nguyên văn) + `weld_map_row` — và **append-only
   theo đúng schema đã chọn**: mỗi lần nhập là MỘT lô mới, cùng mối hàn ở lô
   khác là dòng mới hợp lệ (unique chỉ trong phạm vi một lô). Lô hỏng giữa
   chừng ⇒ rollback toàn bộ, `import_failed` (§1.6). (Bản nháp đầu của plan
   này viết "merge theo identity" — schema và DDL comment của 0001 đã quyết
   khác, và code theo schema.)
4. **Chọn dự án ở appbar**: `ProjectState` (service RCL) + một select cạnh
   brand, hiện trên ba màn project-scoped; dự án đang chọn lưu bằng
   `IPlatform` (browser localStorage / desktop DPAPI file) — đúng hạ tầng W2D-03.
5. **Phân quyền theo pattern sẵn**: đọc = mọi role có `project_access`; ghi =
   `Operator` trở lên qua `AccessGate.Ensure`; tạo dự án = `Admin`
   (`ManageUsers` cũng cấp quyền qua màn Users có sẵn).
6. **Bộ cột là cấu hình dự án, không phải schema** (chi tiết ở §1.5 trên): định
   nghĩa trong `project.field_sets`, giá trị trong `extra_json`; "xoá" = ẩn/lưu
   trữ, dữ liệu không mất. Luật validate bộ cột nằm `WMS.Domain`
   (`EntityFieldSetRules`: key không đụng cột chuẩn, không trùng, kiểu hợp lệ,
   giới hạn số cột tuỳ biến, cột chuẩn chỉ được ẩn/đổi thứ tự).
7. **Màn hình nhận bộ cột động qua API**: mọi list/detail của ba mô-đun đọc
   field-set của dự án rồi tự dựng cột bảng + ô nhập; client không hard-code
   cột nào ngoài cột chuẩn.

## 3. Việc

| Mã | Việc | File chính | Xong khi |
|---|---|---|---|
| W2M-00 ✅ | **Project tối thiểu** — `GET /api/v1/projects` (theo quyền, đã có contract), `POST /api/v1/projects` + `PATCH /api/v1/projects/{code}` (Admin) — **bổ sung contract** một bảng nhỏ; `ProjectRepository` | `src/WMS.Server/Endpoints/ProjectsEndpoints.cs`, `Data/Repositories/ProjectRepository.cs`, api-contract §3.1 bis | Admin tạo dự án qua API, cấp quyền qua màn Users có sẵn, `GET` trả đúng dự án được phép; test HTTP xanh |
| W2M-C0 ✅ | **Nền cột tuỳ biến** — migration `0005`: `project.field_sets JSONB`, `drawing.extra_json`, `material_item.extra_json`; `EntityFieldSetRules` (luật thuần + test); `GET/PUT /api/v1/projects/{code}/field-sets/{entity}` (Operator+); payload dòng ba mô-đun mang `extra` đọc/ghi | `db/migrations/0005_project_field_sets.sql`, `src/WMS.Domain/ProjectControl/EntityFieldSetRules.cs`, `src/WMS.Server/Endpoints/FieldSetEndpoints.cs` | đặt field-set qua API: thêm cột tuỳ biến, ẩn cột chuẩn, đổi thứ tự — kèm validate (key đụng cột chuẩn ⇒ 422); dòng ghi `extra` vào JSONB đọc lại y hệt; migration áp sạch + idempotent, job CI schema vẫn xanh (không thêm bảng, chỉ thêm cột) |
| W2M-01 ✅ | **Luật + API Drawing** | `src/WMS.Domain/ProjectControl/DrawingRules.cs`, `Endpoints/DrawingsEndpoints.cs`, `Data/Repositories/DrawingRepository.cs` | đủ endpoint §3.4 trừ `item_drawing`: list (lọc `number`/`status`/`q=`), GET/POST/PATCH/DELETE mang `version`; trùng `(number, revision)` ⇒ 422; test tích hợp + test luật |
| W2M-02 ✅ | **Màn Drawing List** | `src/WMS.Web.UI/Pages/Drawings.razor` | bảng dày theo design system + chip status + dialog thêm/sửa/xoá + filter; **cột dựng theo field-set của dự án** (nút "Cột": thêm/ẩn/đổi thứ tự, giá trị tuỳ biến nhập trong dialog); chạy thật trên browser **và** desktop (cùng RCL); gate `verify-web.py` xanh |
| W2M-03 ✅ | **Luật + API BOM** | `src/WMS.Domain/Materials/MaterialRules.cs`, `Endpoints/MaterialsEndpoints.cs`, `Data/Repositories/MaterialItemRepository.cs` | đủ endpoint §3.5 trừ `allocations` + `:import`: list (lọc `heatNo`/`grade`/`supplierId`/`q=`), GET/POST/PATCH/DELETE mang `version`; trùng heat ⇒ 422; chọn supplier từ API có sẵn |
| W2M-04 ✅ | **Màn BOM** | `src/WMS.Web.UI/Pages/Materials.razor` | như W2M-02: bảng dày, chip theo vòng đời MTC, filter heat/spec/supplier, **cột động theo field-set** (nút "Cột" + nhập giá trị tuỳ biến) |
| W2M-05 ✅ | **API Weld Map (import + duyệt)** | `src/WMS.Server/Features/WeldMapImport/WeldMapImportService.cs`, `Endpoints/WeldMapEndpoints.cs` | `POST …/weld-map-rows:import` nhận file → `ExcelReader.LoadGrid` → `WeldMapParser` → `WeldMapImportPlanner` → ghi 1 tx (batch + source rows + rows merge theo identity); `GET …/weld-map-rows` (lọc drawingNo/jointNo, page); `GET …/qac-batches` + rows; file hỏng ⇒ `import_failed`, DB sạch không lô dở |
| W2M-06 ✅ | **Màn Weld Map** | `src/WMS.Web.UI/Pages/WeldMap.razor` | lịch sử lô (nguồn, số dòng, thời điểm) + bảng dòng 34 cột cuộn ngang, dialog import kéo-thả file; hiển thị đúng dòng lạ trong `extraJson`; **nút "Cột" chỉnh `WeldMapSettings` của dự án** (cơ chế sẵn có, không cấu trúc mới) |
| W2M-07 ✅ | **Cổng Wave 2M** | — | §4 dưới đây |

Thứ tự: W2M-00 rồi W2M-C0 phải xong trước (mọi thứ ghi cần dự án; mọi màn cần bộ
cột). Sau đó 01→02 và 03→04 là hai cặp độc lập; 05→06 phụ thuộc 00 + C0, đọc
`WeldMapSettings` mặc định (`QacDatasetDefaults`), không phụ thuộc 01/03 — có thể
làm song song.

## 4. Cổng Wave 2M (bàn giao được khi)

1. **Ba màn chạy thật** trên browser và app desktop với server + PostgreSQL thật:
   tạo dự án → vào Drawing List thêm bản vẽ (trùng số+rev bị từ chối) → vào BOM
   thêm heat (trùng heat bị từ chối) → vào Weld Map import một file Excel khách
   thật, lô hiện lên; nhập lần hai là lô mới — dòng cũ giữ nguyên (append-only).
2. **Tuỳ biến cột sống qua đủ vòng**: dự án A thêm cột "Mã sơn" cho Drawing, nhập
   giá trị cho 2 dòng; ẩn cột chuẩn "Kỷ luật"; dự án B không thấy hai thay đổi đó
   (độc lập theo dự án); "xoá" cột tuỳ biến ⇒ cột biến mất khỏi màn nhưng giá trị
   vẫn còn trong API response của dòng cũ.
3. **Không liên kết**: `grep -rn "item_drawing\|material_allocation\|material_issue\|QacLinkMatcher" src/`
   (trừ migration + test schema) ⇒ 0 nơi gọi.
4. Test toàn solution xanh; CI 3 job xanh.
5. Gate browser `verify-web.py` + `verify-signin.py` không hồi quy; thêm hai màn
   mới vào danh sách trang của verify-web.

## 5. Rủi ro đã thấy trước

| Rủi | Cách xử |
|---|---|
| File Excel khách 34 cột, cột lạ | `WeldMapParser` đã giữ nguyên văn vào `extra_json` — màn hình hiển thị phần tử lạ, không mất dữ liệu |
| Người dùng "xoá" nhầm cột có dữ liệu | "Xoá" chỉ ẩn/lưu trữ — giá trị nằm lại trong `extra_json` và API; khôi phục = bật lại cột trong bộ cột |
| Lọc theo cột tuỳ biến | **để sau có chủ ý** (§1.5): cần index GIN từng trường, chỉ làm khi dự án thật cần |
| Lô import lớn chậm | import là 1 tx, báo `import_failed` sớm; điểm nghẽn đo rồi mới tối ưu (chưa thấy trong dữ liệu thật) |
| `supersedes_id` tạo chu trình | `DrawingRules` chặn tại validate — test luật có ca tự trỏ và ca vòng 2 bước |
| Thiếu endpoint tạo dự án trong contract | W2M-00 bổ sung bảng endpoint vào api-contract (cùng cách Wave 1 đã bổ sung `idempotency_key_reuse`) |

## 6. Không làm trong wave này (nhắc lại)

Liên kết giữa ba mô-đun (`QacLinkMatcher`, `item_drawing`, `material_allocation`) ·
blob upload/preview (W2-13) · export điền template khách (W2-12) · `material_issue`
sổ cấp phát (W2-08) · mọi nhóm Wave 2 khác.
