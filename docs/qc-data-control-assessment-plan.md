> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Đánh giá và kế hoạch áp dụng QC Data Control vào WMS

**Ngày đánh giá:** 24/11/2026
**Nguồn tham chiếu:** tài liệu hướng dẫn BIframework QC Data Control, phiên bản 12, PTPSoft, 09/2012 (40 trang)
**Đối tượng đánh giá:** working tree WMS hiện tại, không dùng `git show HEAD` làm nguồn sự thật
**Trạng thái:** QC-0…QC-2 **đã triển khai** — API + lifecycle server + import/export +
qualification gate + job approval/report + màn QC Dioxus Desktop; QC-3 trở đi vẫn là kế hoạch.

> **Cập nhật 05/12/2026 — chuẩn hoá mapping:** bảng `joint`/spool canonical, %NDT numeric
> (`1` = 100%), một luật Status/Error trong `wms-core`, amend kết quả 2 bước có maker-checker,
> inspector FK theo tài khoản, export/import workbook 104 cột (metadata-only), batch PATCH,
> role `ndt-contractor`, change feed/cache cho entity mới. Chi tiết:
> `qc-data-control-mapping-import-export-plan.md` (migration 0026–0039).
> **Cập nhật 25/11/2026 — đã làm gì rồi:** **18 endpoint** `/api/v1/projects/{code}/qc/*`
> (migration 0011–0019), luật thuần `InspectionLifecycleRules`, maker-checker cho hold và cho
> job approval, idempotency user-scope, change feed cho entity QC, màn **QC** trong Dioxus
> Desktop (mọi write đi qua outbox), **import/export Excel all-or-nothing**, **qualification-range
> gate** (`NotJudged` khi thiếu dữ liệu, không suy ra `Eligible`), **job approval + snapshot bất
> biến**, và **báo cáo QC riêng 3 format** (xlsx/pdf/docx) tiếng Việt.
> Đã kiểm chứng: Domain Quality 43/43, `WMS.Server.Tests` 260/260 (gồm 14 test QC), smoke
> `wms-qc-smoke` và `wms-qc-import-smoke` trên DB dev 5433. Đường Rust server vẫn **shadow
> read-only** — .NET tiếp tục là write owner.
> Hợp đồng chi tiết: `api-contract.md` §3.3b.
**Cập nhật 24/11/2026 — Rust/desktop-first:** hướng phát triển mới là chuyển phần mềm sang Rust,
ưu tiên hoàn thiện **desktop app** trước, sau đó mới hoàn thiện server API và ứng dụng quản lý
server. **Web app bị loại khỏi phạm vi**. Đây là quyết định kiến trúc có ảnh hưởng lớn: cần đường
chuyển tiếp có kiểm soát, không big-bang. Chi tiết ở
[`rust-desktop-server-plan.md`](./rust-desktop-server-plan.md).

Tài liệu nguồn là một sổ kiểm soát chất lượng dành cho **piping và structure** trong dự án dầu khí.
Giá trị của nó nằm ở quy trình, ràng buộc và chứng từ QC, không nằm ở giao diện bảng dày đặc
của phần mềm 2012. WMS đã có pipeline sản xuất theo mối hàn và nhiều bảng chất lượng trong
schema, nhưng chưa nối chúng thành một quy trình QC có thể kiểm chứng, chốt và phục vụ báo cáo.

**Kết luận:** nên áp dụng, nhưng theo hướng **kích hoạt và chuẩn hoá nền tảng QC hiện có**, không
copy nguyên mô hình dữ liệu cũ và không chỉ thêm các nút xuất báo cáo.

---

## 1. Tóm tắt đánh giá

| Khía cạnh | Đánh giá | Ý nghĩa đối với WMS |
|---|---|---|
| Định danh và truy vết mối hàn | Rất phù hợp | WMS đã có `weld_map_drawing_no + joint_no`, cần giữ và mở rộng cho mọi hồ sơ QC |
| Sổ kết quả kiểm tra | Cần hiện đại hoá | Dùng sự kiện/chi tiết chuẩn hoá; không nhồi `W517/W418`, `20/30`, kết quả và mã lỗi vào một ô |
| Fit-up → Visual → NDT → sửa chữa → nghiệm thu | Rất phù hợp | Đây là lõi giá trị; hiện WMS mới ghi Passed/Failed ở sáu bước |
| NCR/CAPA, hold/release, phê duyệt | Phù hợp, đang thiếu | Phải bổ sung đối tượng và quyền rõ ràng trước khi dùng trong công việc thật |
| Báo cáo hiệu suất thợ hàn/phân tích lỗi | Rất phù hợp | Chỉ tính sau khi dữ liệu người/lỗi/chiều dài được chuẩn hoá |
| Khóa dữ liệu kỳ báo cáo | Đúng tinh thần, mô hình cũ quá thô | Thay bằng snapshot báo cáo + phê duyệt + hiệu lực pháp lý, không khoá vài ô trong bảng |
| Backup, kiểm tra lỗi, read-only sharing | Phù hợp | WMS có nền phân quyền/sync, nhưng cần chiến lược backup/restore và khoá tri thức |
| Import Excel | Phù hợp | Giữ khuôn all-or-nothing, báo lỗi theo dòng, import không được phá vỡ lịch sử |
| Tính chiều dài theo OD/schedule | Hữu ích nhưng phụ thuộc chuẩn | Cần bảng tra cứu có nguồn/đơn vị; không suy đoán công thức khi thiếu thông số |
| Chặn thợ hàn theo tỷ lệ sửa | Cần tinh chỉnh | Cảnh báo/đình chỉ phải có ngưỡng, mẫu số tối thiểu, phạm vi và phê duyệt mở lại |
| Mã hàn mới khi REJ/RS | Không nên sao chép nguyên | Không tạo mối hàn mới; dùng lượt kiểm tra và lượt sửa chữa gắn với cùng mối hàn |
| Template Excel tùy biến | Nên hoãn sau | Ưu tiên bộ báo cáo tiếng Việt chuẩn, có version và dấu phê duyệt |

Điểm mạnh lớn nhất của WMS so với mô hình cũ là **sự kiện append-only, trạng thái suy dẫn,
quyền theo dự án, import giao dịch và client desktop có outbox/idempotency**. Đó là nền tốt hơn
cho hồ sơ chất lượng chuyên nghiệp so với việc sửa trực tiếp một ô trạng thái.

---

## 2. Những gì tài liệu nguồn thực sự yêu cầu

### 2.1 Cấu trúc dữ liệu và phạm vi

- Phân cấp `Project → Facility → Drawing/Weld Map → Joint`.
- `Facility` là hạng mục/khu vực gia công; WMS hiện có `FacilityCode` trong weld map nhưng
  chưa có danh mục facility độc lập.
- Mối hàn có trạng thái hoàn thành dựa trên toàn bộ công đoạn bắt buộc, không dựa trên một ô
  `Status` do người nhập tự khai.
- Spool là đơn vị nghiệm thu tự nhiên của piping; structure có thể dùng assembly/beam/part.

### 2.2 Quy trình kiểm tra

1. **Fit-up**: kiểm tra trước khi hàn, có số/ngày báo cáo và thông tin chi tiết/piece.
2. **Visual**: kiểm tra ngoại quan sau khi hàn, gắn thợ hàn và WPS.
3. **NDT request**: yêu cầu kiểm tra sau khi Visual đạt, có phương pháp và phạm vi.
4. **NDT result**: RT/UT/MT/PT/PMI/PWHT, có số báo cáo, ngày kiểm tra, kết quả và chứng từ.
5. **Sửa chữa**: REJ/RS/Rework dẫn tới công việc sửa; phải kiểm tra lại bằng phương pháp phù hợp.
6. **Inspection Release Note**: chỉ nghiệm thu spool khi mọi mối hàn bắt buộc đã đạt và không còn
   cảnh báo/lỗi chặn. Đã nghiệm thu là hồ sơ có hiệu lực, không được sửa ngầm.

### 2.3 Các ràng buộc cần giữ

- Chỉ chuyển sang Visual khi Fit-up/Welding cho phép.
- Chỉ yêu cầu NDT khi điều kiện tiên quyết đã đạt và Visual chấp nhận.
- Một mối hàn có thể yêu cầu nhiều phương pháp NDT, mỗi phương pháp có tỷ lệ kiểm tra riêng.
- Accept không được thiếu số báo cáo và tiêu chí nghiệm thu.
- Ngày sửa/kiểm tra lại phải hợp lý; ngày công việc, ngày kiểm tra và thời điểm nhập là ba khái niệm khác nhau.
- Thợ hàn phải đúng hồ sơ năng lực tại ngày thực hiện; không chỉ kiểm tra chứng chỉ còn hiệu lực hôm nay.
- Joint/Spool chưa đạt không được nghiệm thu; dữ liệu thiếu hoặc mâu thuẫn phải thành cảnh báo có người xử lý.
- Không có quyền ghi/kết quả/người sửa là dữ liệu lạc, không được tính vào báo cáo như thể hợp lệ.

### 2.4 Báo cáo và phân tích

- Weld Summary theo bản vẽ và theo tuần.
- Welder Repair Rate: chiều dài hàn, chiều dài lỗi, số mối lỗi và tỷ lệ, theo kỳ/lũy kế.
- Welding Performance: sản lượng và chất lượng, tách dữ liệu tuần hiện tại/lũy kế.
- Báo cáo công ty đa dự án nhưng phải tôn trọng quyền truy cập từng dự án.
- Defect Analysis theo ngày/loại/vị trí/chiều dài/lượt sửa.
- Welder History và Pivot theo line/spool/facility/đợt kiểm tra.
- Release Notes theo spool.

### 2.5 Kiểm soát hệ thống

- Danh mục thợ hàn, loại lỗi, vị trí lỗi, loại mối hàn, WPS, pipe size/schedule.
- Cảnh báo tỷ lệ sửa vượt ngưỡng và chức năng đình chỉ thợ hàn.
- Khóa số liệu đã đưa vào báo cáo kỳ trước; mở khoá phải có quyền và lý do.
- Kiểm tra lỗi toàn dự án, thiếu NDT request/report number, REJ/RS chưa đóng.
- Backup dữ liệu và lịch sử backup.
- Chia sẻ dữ liệu chỉ đọc, import/export Excel, tìm kiếm/nhóm dữ liệu.
- Template báo cáo riêng theo dự án.

---

## 3. WMS hiện có: cái gì dùng được ngay

| Năng lực WMS | Trạng thái | Cách tái sử dụng |
|---|---|---|
| Định danh mối hàn sống qua nhiều lần import | Đã có | Giữ natural key `project + weld_map_drawing_no + joint_no` cho toàn bộ QC |
| Sáu bước sản xuất | Đã có API/UI | Giữ pipeline tổng thể; thêm chi tiết QC bên dưới, không thay đổi nghĩa sáu bước |
| Lịch sử Passed/Failed bất biến | Đã có | Mở rộng nguyên tắc append-only sang lượt kiểm tra/lượt sửa/phê duyệt |
| Trạng thái suy dẫn | Đã có | `JointStageRules` tiếp tục là nguồn duy nhất cho trạng thái pipeline |
| Schema NDT/quality/ITP/WPS/punch | Có trong `0001`, chưa có đường vận hành | Kích hoạt trước, bổ sung chỉ những gì thiếu |
| Domain nghiệm thu AWS/ASME | Có luật thuần và test | Chỉ hiển thị kết luận khi method/code/đầu vào đủ; `NotJudged` không được thành Accept |
| Chứng chỉ và năng lực thợ hàn | Có chứng chỉ/standing/readiness | Bổ sung matching vùng năng lực với joint/WPS tại ngày hàn/ngày sửa |
| Quyền `quality.view/edit/approve` | Đã có catalogue và seed | Dùng ngay cho API mới; thêm `quality.release` nếu tách quyền nghiệm thu |
| Audit | Có bảng append-only và service giao dịch, **chưa nối vào thao tác nghiệp vụ** | QC-1 phải gọi AuditService trong cùng transaction của từng mutation, không coi audit là tự động |
| Báo cáo xlsx/pdf/docx | Đã có khuôn chung | Dùng lại builder + writer, không viết logic báo cáo trong UI |
| Import all-or-nothing | Đã có nhiều parser/service | Dùng đúng khuôn, kèm once-guard cho dữ liệu append-only |
| Desktop outbox/idempotency/cache | Đã có | Mọi write qua SyncService; API mới phải mở rộng resource/cache invalidation |
| Blob tables | Có schema, chưa có store vận hành | Hoàn thiện trước khi gắn hồ sơ NDT/WPS; không lưu đường dẫn tùy tiện trên client |

**Khoảng cách chính:** WMS hiện mới trả lời tốt “mối hàn đang ở bước nào”; tài liệu tham chiếu
đòi hỏi “ai đã kiểm tra cái gì, theo phương pháp nào, bằng chứng nào, kết quả gì, ai đã sửa,
ai đã phê duyệt, vì sao được nghiệm thu”.

---

## 4. Đề xuất mô hình dữ liệu mục tiêu

Nguyên tắc: **một sự thật nghiệp vụ, một nơi chứa**. Không tạo bảng `qc_ndt_result` song song
khi `ndt_result` đã có; cũng không coi một dòng `item_activity` chung là đủ cho NCR chuyên nghiệp.

**Quyết định bắt buộc trước QC-1 — quyền sở hữu kết quả:** pipeline sống hiện nay ghi Visual/NDT
Passed/Failed vào `joint_stage_event` theo natural key weld map. `ndt_result` là bảng chi tiết theo
`item_id` + `activity_id`; dùng nó như nguồn kết quả thứ hai sẽ tạo hai sự thật không có luật đồng bộ.
Phải chọn một trong hai hướng và ghi rõ trong API contract:

- **Khuyến nghị:** `joint_stage_event` giữ verdict tổng hợp của sáu bước; lượt kiểm tra chi tiết
  (NDT request/result/defect/repair/re-exam) là evidence bên dưới. Khi tạo lượt chi tiết, cùng
  transaction phải append đúng stage event tương ứng; `JointStageRules` vẫn là nguồn trạng thái duy nhất.
- **Thay thế:** gộp pipeline về cùng khóa với `ndt_result` và cho `JointStageRules` đọc verdict từ
  nguồn đó. Hướng này có migration/backfill lớn hơn và không nên làm trong giai đoạn đầu.

Nếu chưa chốt được ánh xạ `item ↔ weld-map natural key` thì không ghi `ndt_result` cho pipeline hiện tại.

### 4.1 Mối hàn và đơn vị nghiệm thu

- `weld_map_row` là sổ yêu cầu theo batch.
- `joint_stage_event` là sổ kết quả sáu bước theo natural key.
- Bổ sung **joint QC identity** bền vững nếu cần quản lý vòng sửa dài hạn: project, drawing, joint,
  revision tham chiếu, facility, line/system, spool/assembly code, trạng thái hiệu lực.
- `item` và `item_drawing` có thể dùng cho spool/assembly, nhưng cần quyết định ánh xạ rõ với
  mối hàn; không lưu cùng một mã ở hai bảng mà không có ràng buộc.
- Spool phải có quan hệ nhiều–nhiều với mối hàn nếu một mối hàn có thể thuộc nhiều cấu trúc
  nghiệm thu; nếu quy tắc dự án là một mối hàn thuộc đúng một spool thì dùng FK và ghi quy tắc.

### 4.2 Lượt kiểm tra và kết quả

Mỗi lượt kiểm tra phải có:

- mã nội bộ duy nhất;
- mối hàn/đơn vị;
- phương pháp `FitUp`, `VT`, `RT`, `UT`, `MT`, `PT`, `PMI`, `PWHT` (tên code thống nhất);
- số yêu cầu, số báo cáo, ngày kiểm tra, ngày nhập, coverage;
- người thực hiện và người ghi;
- tiêu chí nghiệm thu: standard, edition, clause, procedure;
- kết quả `Pending/Accept/Reject/Repair/Rework`;
- liên kết tới bằng chứng;
- lượt trước/lượt sửa/re-exam để truy vết vòng lặp.

`ndt_result` đã có sẵn `activity_id`, `item_id` (cả hai NOT NULL, FK cascade), `method`, report,
date, coverage, inspector, defect measurement và `repair_ref`; không phải thêm lại các cột đó.
Thiếu/không đủ là: ánh xạ tới natural key weld-map, request ID, attempt/re-exam relation, defect
nhiều dòng, inspector identity gắn tài khoản, bằng chứng blob và luật đồng bộ với `joint_stage_event`.
Nếu dùng bảng này, phải thêm liên kết QC tường minh, xoá ràng buộc cascade cho hồ sơ lịch sử và
chặn xoá mọi bản ghi đã có hiệu lực bằng migration mới.

### 4.3 Lỗi chi tiết

Một lượt kiểm tra có thể có nhiều lỗi. Tách `ndt_defect` (hoặc tên tương đương) gồm:

- defect code/type;
- vị trí/clock position/chi tiết;
- kích thước, chiều dài, độ sâu, đơn vị;
- ảnh minh hoạ/marker;
- người ghi nhận;
- trạng thái xử lý và liên kết repair/NCR.

Nhờ đó báo cáo “tỷ lệ chiều dài lỗi” và “số lỗi” không lẫn nhau, và một lỗi nhiều vị trí không bị
ép vào một chuỗi `/`.

### 4.4 Người thực hiện và chiều dài phân bổ

Dùng bảng nối `weld_execution` hoặc `joint_welder` thay vì ô nhiều mã:

- mối hàn/lượt hàn;
- welder ID;
- WPS revision;
- certificate ID;
- process/position;
- chiều dài được ghi nhận hoặc tỷ lệ phân bổ;
- ngày thực hiện;
- lý do ghi nhận/nguồn dữ liệu.

Nếu phân bổ đều nhiều thợ, phải lưu **quy tắc phân bổ** và số liệu dùng trong báo cáo. Không được
tính lại theo cách khác nhau giữa API, UI và Excel.

### 4.5 Sửa chữa và NCR

Tách hai khái niệm:

- **Repair record**: công việc sửa mối hàn, thợ sửa, ngày, WPS/certificate, chiều dài, phương pháp
  kiểm tra lại bắt buộc.
- **NCR**: khiếm khuyết cần kiểm soát, phân loại, nguyên nhân, biện pháp, phê duyệt và đóng.

Một REJ có thể mở NCR hoặc chỉ yêu cầu repair tùy quy tắc dự án. Không gộp NCR thành một
`item_activity Failed`, vì NCR có vòng đời và trách nhiệm độc lập.

NCR tối thiểu: number, source inspection, severity, owner, due date, containment/disposition,
root cause, corrective action, verification evidence, closure approval.

### 4.6 Nghiệm thu/hold/release

- Hold lý do rõ ràng, có người đặt và ngày.
- Chỉ người có `quality.approve` (và `quality.release` nếu tách riêng quyền nghiệm thu) được gỡ hold/phê duyệt.
- Release Note là hồ sơ **đã chốt**, có số/ngày/revision, danh sách spool/mối hàn và snapshot điều kiện
  nghiệm thu tại thời điểm phê duyệt.
- Phê duyệt không sửa các sự kiện gốc; sai sót được xử lý bằng hiệu lực/thu hồi/chứng từ đính chính.
- Người tạo và người phê duyệt không được trùng nhau ở các hành động bắt buộc maker-checker.
  Quy tắc này vẫn áp dụng cho tài khoản global Admin; `ProjectPermissions.Allowed` cấp mọi quyền cho
  Admin nhưng không thay thế kiểm tra tách người. Hai tài khoản Admin của cùng một người không
  được coi là hai người phê duyệt; hệ thống phải chặn self-approval/release.

### 4.7 Audit và bằng chứng

- Mỗi lần ghi/approve/reopen/override phải có `created_by`, thời gian, operation ID, lý do và before/after.
  Việc này phải được test trên DB thật; hiện `AuditService` chưa được gọi từ repository production.
- Bằng chứng phải nằm trong blob store có SHA-256, dung lượng, MIME và quyền tải xuống. Blob hiện
  mới có schema: phải xây upload/download/kiểm tra hash, và không nhận `report_file_rel` hay
  đường dẫn tự do làm bằng chứng bắt buộc.
- Không xoá cứng hồ sơ QC đã có hiệu lực; thu hồi/đính chính thay cho xoá. Các FK `ON DELETE
  CASCADE` hiện có của `item_activity`/`item` cần được rà và thay bằng hạn chế xoá trong migration mới.

---

## 5. Phân quyền đề xuất

Các key hiện có nên được dùng ngay:

| Hành động | Quyền |
|---|---|
| Xem mối hàn/lịch sử QC/báo cáo trong phạm vi dự án | `quality.view` |
| Ghi request/kết quả/sửa chữa | `quality.edit` |
| Ghi kết quả sản xuất | `production.edit` |
| Phê duyệt NCR, gỡ hold, chốt/phê duyệt báo cáo | `quality.approve` |
| Xuất báo cáo | `quality.view` + `export.run` |
| Cấu hình tiêu chí/ngưỡng theo dự án | `quality.approve` + `project.edit` |

Key mới nên cân nhắc:

- `quality.release`: nghiệm thu spool/drawing, tách khỏi phê duyệt kỹ thuật thông thường.
- `quality.admin`: sửa danh mục lỗi/tiêu chí/mở khoá dữ liệu đã chốt.

Nếu thêm key, phải sửa đồng bộ `ProjectPermissions.AllKeys`, `ProjectPermGroups` ở panel, seed
migration mới, `docs/api-contract.md`, endpoint enforcement và test phân quyền. Không sửa migration
`0006`/`0008` đã chạy. Thêm key chưa đủ: maker-checker phải chặn cả Admin tự duyệt/release.

---

## 6. Quy tắc nghiệp vụ cần thống nhất trước khi code

1. **Điều kiện Complete**: tất cả phương pháp bắt buộc đã Accept, không còn REJ/Rework/Repair mở,
   không hold, mọi report/evidence bắt buộc đã có.
2. **NDT percentage**: 0–100 ở cấp joint; 100% là bắt buộc. Cách chọn mẫu phải được ghi lại và
   không thay đổi ngầm sau khi đã kiểm tra. PWHT/PMI thường không phải kiểm tra theo phần trăm;
   chúng cần yêu cầu riêng và không bị ép vào cùng danh mục `%RT/%UT/%MT/%PT` như tài liệu cũ.
3. **Thứ tự ngày**: sửa chữa phải sau khi phát hiện lỗi; kiểm tra lại phải sau khi sửa; ngoại lệ
   phải có lý do và quyền phê duyệt.
4. **Kết quả**: Accept phải có số báo cáo và tiêu chí; Reject/Repair phải mở việc xử lý; Pending
   không bao giờ được tính là hoàn thành.
5. **Repair rate**: phải chốt công thức, đơn vị và mẫu số. Ví dụ đề xuất:
   `repair_rate = tổng chiều dài lỗi thuộc phạm vi kỳ / tổng chiều dài hàn thuộc cùng phạm vi`.
   Phải chốt thêm: đếm lỗi gốc một lần hay đếm cả lần phát hiện lại, có cộng chiều dài hàn sửa
   vào mẫu số không, nguồn chiều dài hàn, cách phân bổ nhiều thợ và cách quy thuộc kỳ khi nhập
   muộn/backdate. Lưu rule version cùng số liệu báo cáo để kết quả tái lập được.
   Công thức thay thế theo số mối phải có tên riêng, không gọi chung là “repair rate”.
6. **Kỳ báo cáo**: chọn `ngày kiểm tra`, `ngày nhập hệ thống` hoặc `ngày phê duyệt` và hiển thị rõ
   trên báo cáo. Không dùng ngày nhập để đẩy kết quả sang tuần khác.
7. **Mẫu số tối thiểu**: không đình chỉ thợ vì 1/1 lỗi khi chưa đủ dữ liệu; ngưỡng và mẫu số
   tối thiểu thuộc cấu hình dự án, có version và lý do.
8. **Năng lực**: so khớp process, position, base material group, thickness, OD, backing và vùng
   qualification/WPS tại **ngày thực hiện**; thiếu dữ liệu là NotJudged/cảnh báo, không tự động hợp lệ.
9. **Mâu thuẫn**: sai khác giữa report và joint phải tạo issue có owner; không tự sửa dữ liệu lịch sử.
10. **Spool release**: spool rỗng, joint đã xoá, joint bị loại trừ và joint chưa đạt phải được tính
    đúng; joint xoá chỉ được loại khỏi phạm vi bằng lý do có phê duyệt, không xoá mất lịch sử.
11. **Số báo cáo**: hiện `idx_ndt_report_no` bắt buộc duy nhất theo `(project_id, report_no)` cho mọi
    method. Hoặc giữ phạm vi đó, hoặc migration mới phải thay index sau khi làm sạch/đối soát dữ liệu;
    không thể thêm `(project, method, report_no)` mà bỏ qua index cũ. Luôn trim/chuẩn hoá và trả 422
    có dòng/lý do trước khi unique index ném 500.
12. **Ngày công việc vs thời điểm nhập**: giữ cả hai; audit dùng UTC, báo cáo dùng ngày công việc/ngày
    kiểm tra đã chọn, UI ghi rõ cơ sở tính.

---

## 7. Lộ trình áp dụng

Ưu tiên là làm cho **một mối hàn có hồ sơ QC đúng** trước, rồi mới mở rộng báo cáo và dữ liệu diện rộng.
Mỗi giai đoạn có cổng nghiệm thu; không triển khai song song quá sâu vào desktop/web khi Domain/API
chưa ổn định.

### Giai đoạn QC-0 — Chốt phạm vi và luật (2–3 ngày)

**Công việc**

- Chốt piping/structure, danh mục phương pháp, kết quả, vai trò và chuẩn nghiệm thu áp dụng.
- Chốt spool/line/facility/report group và cách ánh xạ với weld map.
- Chốt công thức repair rate/performance, ngày gốc báo cáo, mẫu số tối thiểu và ngưỡng đình chỉ.
- Chốt maker-checker, người được phê duyệt và chính sách dữ liệu lịch sử.
- Chọn một dự án/drawing thật làm golden dataset; lập bộ ca kiểm thử theo tài liệu.

**Đầu ra**

- Bảng quy tắc được phê duyệt, không còn câu hỏi mở ảnh hưởng schema.
- Tài liệu Domain rule và acceptance test tương ứng.
- Kế hoạch migration mới, không sửa migration đã áp.

**Cổng**

- Người phụ trách QC ký/duyệt bộ quy tắc và bộ ca kiểm thử.
- Có ít nhất một joint/spool mẫu với Fit-up, Visual, NDT REJ, sửa, kiểm tra lại Accept.

### Giai đoạn QC-1 — Nền dữ liệu và danh mục (1–2 tuần)

**Công việc**

- Rà soát `item`, `item_activity`, `ndt_result`, `quality_event`, `punch_item`, ITP/WPS hiện có.
- Chốt quyền sở hữu kết quả và ánh xạ `item ↔ natural key` như §4; có migration/backfill rõ ràng.
- Thêm migration mới cho những thiếu hụt tối thiểu: facility, line/spool mapping, defect detail,
  repair/re-exam, request/report, release, NCR nếu phạm vi yêu cầu. `quality_event` hiện unique
  `(project, welder, joint_ref, event_type, event_date)` nên không đủ cho nhiều attempt/inspector/defect;
  phải thay/mở rộng, không dùng nguyên trạng.
- Chuẩn hoá method/status/code và ràng buộc unique; giữ hoặc migrate có kế hoạch
  `idx_ndt_report_no(project_id, report_no)`.
- Xây blob store tối thiểu cho báo cáo/WPS/ảnh lỗi: upload/download/kiểm tra hash, MIME, dung lượng,
  quyền truy cập; bỏ cascade xoá hồ sơ QC lịch sử và chặn bằng chứng dạng đường dẫn tự do.
- Bổ sung cấu hình dự án có version cho ngưỡng, chuẩn, thời gian tối thiểu giữa các bước.

**Đầu ra**

- Migration chạy được trên DB thật, idempotent, checksum đúng.
- Dữ liệu cũ không bị mất; bảng mới điền được bằng ETL/backfill có báo cáo.
- API danh mục/cấu hình có phân quyền.

**Cổng**

- Một joint có đầy đủ request/result/defect/repair/re-exam mà không ghi trùng lặp.
- Report number trùng bị trả 422 có dòng/lý do, không 500.
- Truy vấm được mọi hồ sơ của một heat/một thợ/một spool.

### Giai đoạn QC-2 — Luật thuần và API vòng đời (2–3 tuần)

**Công việc Domain**

- `InspectionLifecycleRules`: prerequisite, attempt, repair, re-exam, hold, complete.
- `NdtCoverageRules`: yêu cầu/phương pháp/coverage và kiểm tra đủ chứng từ.
- `QualificationRules`: so khớp WPS/certificate/joint tại ngày thực hiện.
- `RepairRateRules`: công thức, kỳ, mẫu số tối thiểu, warning/stop.
- `ReleaseRules`: spool/drawing đủ điều kiện, exception, maker-checker.
- `ReportSnapshotRules`: chốt dữ liệu, hiệu lực, đính chính.

**Công việc Server**

- Endpoints theo project-scoped; mọi đường qua `EnsureCanAccess` + `EnsurePermission`.
- Ghi request/result/defect/repair/approve/release và stage event tổng hợp trong cùng transaction;
  audit cùng transaction. Đọc/khoá lịch sử joint rồi validate và append nguyên tử để hai request
  đồng thời không cùng vượt qua gate; hiện `JointProductionService.Record` đọc và ghi tách kết nối.
- Append-only cho kết quả đã xảy ra; không dùng version/409 để sửa sự kiện.
- Bắt buộc Idempotency-Key cho mọi write ở server, không chỉ gửi header từ client. Replay phải
  gắn với user/scope đã tạo; hiện middleware không chặn user khác biết key đọc response.
- Trả `NotJudged` khi thiếu dữ liệu, không tự kết luận Accept; chặn self-approval/release kể cả Admin.
- Mở rộng change feed cho từng bảng QC với đúng quyền view; thêm `CacheKeys.InvalidateForEntity`.
  Bảng append-only poll theo `created_at`, bảng mutable theo `updated_at` và giữ cursor overlap.

**Cổng**

- Test Domain phủ các nhánh: thiếu chứng từ, sai thứ tự, lỗi chưa đóng, certificate hết hạn tại
  ngày hàn, quyền thiếu, replay, stale conflict cho master data, report trùng.
- Test concurrency: hai request cùng append kết quả cho một joint không vượt gate/thứ tự.
- Hai người không thể tự phê duyệt hành động của mình; Admin cũng bị chặn.
- Không thể ghi NDT Accept thiếu report/tiêu chí.
- API không trả 5xx với dữ liệu hợp lệ nhưng vi phạm unique.

### Giai đoạn QC-3 — Desktop UI (3–4 tuần)

**Màn hình**

- Joint QC detail: tổng quan sáu bước, checklist phương pháp, lịch sử, lỗi, sửa, bằng chứng.
- Record Fit-up/Visual: form ngắn, report no/date, người thực hiện, kết quả.
- NDT Request: chọn mối hàn đủ điều kiện, phương pháp/coverage, ngày, ghi chú.
- NDT Result: report no, method, code/clause, defect nhiều dòng, quyết định Accept/Reject.
- Repair & Re-exam: tạo lượt sửa, chọn thợ/WPS/cert, chọn phương pháp kiểm tra lại.
- Hold/Release: danh sách chặn, quyền, lý do, snapshot nghiệm thu.
- QC Exception Queue: thiếu report, REJ/RS chưa đóng, lỗi dữ liệu, overdue, mối không đạt.

**Yêu cầu UI**

- Dioxus Desktop; write qua sync client (`wms-api`/`wms-sync` khi chuyển Rust, tương đương
  `SyncService` hiện tại); xử lý `IsQueued` đúng loại thao tác. Endpoint QC mới phải có resource key
  mang project + joint/inspection identity; không dùng chung bucket `:new` vì một request bị từ chối
  sẽ chặn các write khác trên cùng dự án.
- Hiển thị “chờ gửi” rõ ràng; không giả vờ đã nghiệm thu khi chưa có phản hồi server cho
  hành động cần server quyết định.
- Không hiển thị nút Approve/Release khi không có quyền; không màu đỏ cho mọi con số 0.
- Kiểm tra kích thước cửa sổ tối thiểu 360px và màn hình desktop; bảng dày chuyển thành card/drawer.

**Cổng**

- Chạy app Windows thật, không chỉ build.
- Không còn yêu cầu Chromium/WebAssembly/antiforgery Blazor; UI desktop Dioxus có test tương tác.
- Offline/retry không tạo bản ghi trùng.
- Người dùng thực hiện được toàn bộ vòng REJ → repair → re-exam Accept → release.

### Giai đoạn QC-4 — Báo cáo, chốt số liệu và phân tích (2 tuần)

- Weld Summary theo drawing và tuần.
- NDT request/result register.
- Repair Rate và Welding Performance theo dự án/công ty.
- Defect Analysis/Pivot/Welder History.
- Inspection Release Note.
- Snapshot báo cáo: lưu **toàn bộ dataset đã render** (rows/metrics/parameters), rule version,
  cutoff, source references, file SHA-256, người tạo, người phê duyệt, trạng thái
  Draft/Approved/Superseded. Chỉ hash file không đủ để bảo đảm báo cáo cũ không đổi; phải render
  từ dataset bất biến, không sinh lại từ dữ liệu nguồn đang sống.
- Excel/PDF/DOCX dùng chung model; header/footer tiếng Việt, đơn vị rõ ràng.
- Báo cáo đa dự án kiểm tra quyền theo từng dự án; không đếm dự án người dùng không được xem.

**Cổng**

- Số liệu UI/API/Excel/PDF cùng khớp với golden dataset.
- Báo cáo đã Approved không thay đổi khi dữ liệu nguồn được đính chính; tạo revision mới.
- Có thể giải thích từng con số về tới joint/inspection/defect/welder.
- Báo cáo không còn dùng công thức khác nhau giữa project và company.

### Giai đoạn QC-5 — Nhập dữ liệu cũ, dùng thử và bàn giao (2–3 tuần)

- Parser riêng cho Data Control cũ; ánh xạ cột, không import bừa.
- Dry-run trả row errors/warnings, không ghi nếu có lỗi chặn.
- Chuẩn hoá `/` lists thành dòng nối; dữ liệu không parse được giữ raw snapshot để người xử lý.
- Đối soát tổng số joint/length/defect/report trước và sau import.
- Chạy shadow reporting một kỳ: báo cáo mới và cũ song song.
- Training theo vai trò, tài liệu vận hành, backup/restore drill.
- Cutover theo dự án; giữ chế độ chỉ đọc dữ liệu cũ.

**Cổng**

- Không còn joint mồ côi, report trùng, lỗi không có chủ sở hữu.
- Khôi phục backup thành công và khớp checksum/số bản ghi.
- Người dùng thật hoàn tất một kỳ báo cáo và một release note mà không cần sửa DB tay.

---

## 8. Kế hoạch import dữ liệu cũ

### Nguyên tắc

- Không đọc file cũ trực tiếp trong production.
- Giữ nguyên file gốc + SHA-256 + sheet + import batch + raw row.
- Parse ra bản chuẩn hoá; raw snapshot là bằng chứng, không phải nguồn tính báo cáo.
- Import là giao dịch; lỗi dòng nào hiển thị đúng số dòng Excel.
- Không suy đoán thợ/lỗi/ngày khi chuỗi không rõ; đưa vào issue queue.

### Thứ tự import

1. Project/facility/line/spool.
2. Welder/WPS/certificate nếu có nguồn tin cậy.
3. Drawing/weld map theo batch.
4. Fit-up/Visual report numbers và dates.
5. NDT requests/results/defects.
6. Repair/re-exam.
7. Release notes.
8. Khóa/backup và đối soát.

### Quy tắc chuyển đổi

| Dữ liệu cũ | Cách xử lý |
|---|---|
| `W517/W418/W652` | Tách thành execution rows; mỗi mã phải khớp roster |
| `20/30` theo `Defect ID` | Tách theo đúng thứ tự; độ dài mỗi thợ phải hợp lệ |
| `REJ`, `RS`, `R1`, `RW` | Chuyển thành inspection attempt + repair attempt; không tạo joint mới |
| `RT Report No` nhiều cột | Chuẩn hoá theo method, giữ report cũ nếu thật sự có |
| `Status=Completed` | Không tin tuyệt đối; suy lại từ chứng từ hoặc ghi nguồn legacy + warning |
| Ngày Entry | Lưu riêng; không dùng thay ngày kiểm tra |
| `Length` suy từ OD/schedule | Chỉ tính khi lookup có nguồn và đủ thông số; nếu không giữ raw/cảnh báo |
| Joint bị xoá | Giữ tombstone và lý do, không xoá khỏi lịch sử spool |

---

## 9. Những gì không nên sao chép từ tài liệu 2012

1. **Một bảng Data Control chứa tất cả** — dễ sửa nhầm, khó audit và không mở rộng được.
2. **Nhiều giá trị trong một ô** — khóa ngoại, validation và báo cáo đều yếu.
3. **Tạo joint mới khi REJ/RS** — phá vỡ định danh và lịch sử sản xuất.
4. **Dùng màu làm trạng thái chính** — màu chỉ là gợi ý; trạng thái phải là dữ liệu.
5. **Xoá dữ liệu để consolidate/cleanup** — dùng archive/tombstone/quy trình đính chính.
6. **Khóa vài cột để giữ báo cáo tuần trước** — dùng snapshot có phê duyệt.
7. **Report template tự do không version** — template phải version, có quyền và kiểm thử output.
8. **Đình chỉ thợ bằng một nút không lý do/ngưỡng/mẫu số** — phải là quyết định có kiểm soát.
9. **Dùng chung một report number cho mọi loại không rõ phạm vi** — chốt unique theo loại/project.
10. **Mọi thứ đều online/đồng bộ ngay** — giữ outbox, nhưng hành động cần server quyết định phải hiển thị
    đúng trạng thái chờ và không tự phê duyệt offline.

---

## 10. Rủi ro và cách giảm thiểu

| Rủi ro | Mức | Cách xử lý |
|---|---|---|
| Trùng lặp hai mô hình QC | Cao | Kích hoạt bảng hiện có, migration chỉ bổ sung thiếu hụt, kiểm tra dependency trước khi thêm bảng |
| Báo cáo sai do công thức chưa chốt | Cao | Golden dataset, chốt công thức ở QC-0, unit test biên |
| Hai nguồn kết quả QC không đồng bộ | Cao | Chốt verdict owner trong §4; stage event + evidence ghi cùng transaction |
| `ndt_result` không gắn được với pipeline natural key | Cao | Chốt `item ↔ weld-map` mapping hoặc thêm joint-QC link trước QC-1 |
| Ghi nhầm joint sau import lại | Cao | Natural key + snapshot batch, không FK vào row ID |
| Accept thiếu bằng chứng | Cao | Server gate bắt buộc report/standard/clause/evidence |
| Phê duyệt vượt quyền/tự phê duyệt | Cao | Permission gate + maker-checker + audit; chặn cả Admin tự duyệt |
| Offline replay tạo trùng/lộ dữ liệu user khác | Cao | Bắt buộc idempotency, bind replay theo user/scope, resource key riêng cho QC |
| Audit chỉ có hạ tầng, không được ghi | Cao | Ghi AuditService trong transaction; test mutation là có audit |
| Mất bằng chứng do cascade delete | Cao | Bỏ cascade cho hồ sơ hiệu lực; chỉ nhận blob reference đã xác thực |
| Import dữ liệu cũ bẩn | Cao | Dry-run, raw snapshot, issue queue, đối soát tổng |
| Desktop/web lệch luật | Cao | Domain thuần dùng chung, API là chốt chặn cuối |
| Chuyển .NET sang Rust làm mất tương thích/ghi chồng dữ liệu | Cao | Strangler qua API/PostgreSQL, parity test, feature flag, rollback; không big-bang |
| Server manager bị trộn với nghiệp vụ QC hoặc dùng chung kho tài khoản | Cao | Process độc lập, kho admin riêng, API quản trị tách biệt, audit riêng |
| Quá nhiều tính năng cùng lúc | Trung bình | Chỉ triển khai đến khi cổng từng giai đoạn đạt |

---

## 11. Ước lượng và thứ tự nguồn lực

| Giai đoạn | Thời lượng điển hình | Vai trò chính |
|---|---:|---|
| QC-0 | 2–3 ngày | QC lead, product owner, welding engineer |
| QC-1 | 1–2 tuần | Backend/DBA, QC lead |
| QC-2 | 2–3 tuần | Backend, Domain, QA |
| QC-3 | 3–4 tuần | Dioxus Desktop, desktop QA |
| QC-4 | 2 tuần | Rust backend/reporting, QC lead |
| QC-5 | 2–3 tuần | Data migration, QA, người dùng thật |
| Rust-0…Rust-5 | 15–31 tuần | Nền Rust + desktop + server API + server manager |

Tổng khoảng **10–14 tuần cho một đội nhỏ**, chưa gồm thời gian chờ quyết định/chuẩn hóa dữ liệu.
Nếu chỉ có một lập trình viên, nên kéo dài và giữ thứ tự; không rút gọn QC-0/QC-1/QC-2 vì
ba phần này quyết định tính đúng đắn của toàn bộ hệ thống. Ước lượng Rust-0…Rust-4 là công
riêng; không cộng dồn máy móc với QC vì có thể làm song song/trước khi bổ sung tính năng mới.
Chi tiết thứ tự ưu tiên desktop/web/server ở tài liệu Rust.

Thứ tự nên làm:

1. Joint QC detail + Fit-up/Visual + NDT result + defect/repair/re-exam.
2. Exception queue + qualification check + hold/release.
3. Repair rate/performance + defect analysis.
4. Company report, pivot, welder history.
5. Template tùy biến, tích hợp LIMS/email/ERP, barcode nâng cao.

---

## 12. Checklist nghiệm thu tổng thể

- [ ] Mỗi joint có một định danh bền qua import lại.
- [ ] Kết quả tổng hợp của sáu bước và chi tiết kiểm tra có một quyền sở hữu rõ ràng, ghi cùng transaction.
- [ ] Mỗi phương pháp kiểm tra có request/result/attempt riêng.
- [ ] Accept không thể thiếu report/standard/clause/evidence bắt buộc.
- [ ] REJ mở repair/NCR; repair mở re-exam; re-exam phải đạt mới đóng.
- [ ] Joint/Spool Complete là suy dẫn, không phải ô người dùng tự đánh dấu.
- [ ] Năng lực thợ/WPS được kiểm tra tại ngày thực hiện.
- [ ] Quyền ghi/phê duyệt/xuất/đình chỉ được test cả API lẫn UI; Admin không tự duyệt/release.
- [ ] Audit đủ ai/khi/what/why/before/after cho mọi hành động QC, được ghi cùng transaction.
- [ ] Báo cáo UI/API/XLSX/PDF/DOCX khớp nhau và truy vết được về nguồn.
- [ ] Báo cáo đã chốt có dataset snapshot/version/phê duyệt, không tự đổi khi nguồn đổi.
- [ ] Import cũ all-or-nothing, có raw snapshot và báo cáo đối soát.
- [ ] Backup/restore drill thành công.
- [ ] Desktop offline retry không tạo trùng; cache/outbox không mất khi restart.
- [ ] Rust desktop tương thích API/PostgreSQL hiện tại; luồng chính đạt parity trước khi thay thế.
- [ ] Server manager không chứa logic QC; chỉ vận hành, cấu hình, backup/restore và phân quyền quản trị.
- [ ] Không triển khai thêm web app; desktop Rust là client duy nhất được đầu tư.
- [ ] Người dùng thật hoàn tất vòng REJ → repair → re-exam → release trong một kỳ thử.

---

## 13. Việc cần quyết định trước lần triển khai đầu tiên

1. Dự án nào dùng piping, structure hay cả hai; đơn vị nghiệm thu chính là spool, assembly hay drawing?
2. Weld map có đủ `line/system/facility/spool` chưa, hay cần import từ nguồn khác? Ánh xạ
   `item` hiện có với natural key weld-map sẽ theo hướng nào?
3. `joint_stage_event` giữ verdict tổng hợp và `ndt_result` giữ evidence, hay gộp về một nguồn khác?
4. Tiêu chuẩn nghiệm thu nào áp dụng cho từng dự án/phương pháp?
5. Repair rate tính theo chiều dài hay số mối; mẫu số tối thiểu và ngưỡng warning/stop?
6. Ai được phê duyệt, ai được gỡ hold, ai được nghiệm thu; Admin có bị chặn tự duyệt/release không?
7. Dữ liệu lịch sử cũ cần nhập sâu đến đâu: chỉ joint/result hay cả defect/repair/release?
8. Có cần chữ ký điện tử pháp lý hay chỉ approval có audit và xác thực tài khoản?
9. Thời gian giữ hồ sơ, backup, disaster recovery và quyền truy cập hồ sơ sau khi dự án đóng?
10. Server API chuyển Rust ngay sau desktop parity hay sau thêm một kỳ ổn định? Desktop dùng
    Dioxus Desktop; web app không thuộc phạm vi.

Khi mười câu này được chốt, có thể bắt đầu QC-0/Rust-0 và soạn migration QC-1 mà không phải sửa lại
kiến trúc giữa đường. Các quyết định Rust mặc định đã được đề xuất trong tài liệu chuyển đổi.
