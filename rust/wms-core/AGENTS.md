# Luật nghiệp vụ dùng chung

Đọc cùng [hướng dẫn gốc](../../AGENTS.md). Mọi hàm quyết định nghiệp vụ ở đây phải chạy được với dữ liệu đầu vào thuần.
Đặt test cạnh luật. SQL, IO, HTTP, Dioxus ở lớp gọi. Dùng [wms-contract](../wms-contract/src/) cho DTO và enum, [wms-file](../wms-file/src/) cho định dạng file.

## Chọn điểm sửa và test

| Nghiệp vụ | Nguồn luật | Test tích hợp trong [wms-server/tests](../wms-server/tests/) |
|---|---|---|
| Pipeline | [src/lib.rs](src/lib.rs) | `production_write`, `import_write` |
| QC, NDT, chứng cứ | [src/quality/](src/quality/) | `qc_service`, `ndt_request` |
| WPS | [src/wps.rs](src/wps.rs), [parser](src/imports/wps_import.rs) | `wps_write` |
| Import, cập nhật từng trường | [src/imports/](src/imports/), [registers](src/registers.rs) | `import_write`, `registers_write`, `materials_write` |
| Quyền, tài khoản | [src/security/](src/security/), [phân quyền](../../docs/admin-panel.md) | `users_contract`, `org_fence` |
| Cấu hình, tiến trình, backup | [src/manager/](src/manager/) | Chạy thêm `-p wms-manager` |

Từ gốc repo, ví dụ `cargo test --manifest-path rust/Cargo.toml -p wms-core quality::` rồi `cargo test --manifest-path rust/Cargo.toml -p wms-server --test qc_service` trên DB thử.

## Pipeline và QC

- Khóa mối hàn là `(project_id, weld_map_drawing_no, joint_no)`. Lưu sự kiện `joint_stage_event` theo kiểu chỉ thêm. Suy ra bước và người giữ qua `derive_flow` theo thứ tự id tăng. UI cập nhật trước khi nhận phản hồi cũng dùng luật này.
- Giữ thứ tự 7 bước và 7 cột trong ba định dạng báo cáo tiếng Việt. Cutting → Dimension (Dim Before Welding) → FitUp → Welding → Visual → NDT → DimensionAfterWelding (Dim After Welding).
- Construction gửi `Submitted` với `production.submit`. QC chấm `Passed` hoặc `Failed` với `production.judge`. `production.edit` để dành. ACC sang bước kế, REJ theo `rework_target` (Cutting và Visual giữ nguyên bước). Gửi Welding chuyển thẳng sang Visual.
- Bằng chứng QC chỉ thêm. Trùng số báo cáo, trùng repair hoặc vi phạm nghiệp vụ trả 422. Không tự giải phóng hold mình lập. Snapshot job approval bất biến. Thiếu dữ liệu qualification trả `NotJudged`. Truy vấn orphan chỉ đọc, không dựng mối hàn giả.
- Đọc yêu cầu NDT từ `joint_ndt_requirement` qua [required_methods](src/quality/data_control.rs). Migration 0039 chiếu từ weld map, `1` là 100%. Không suy ra phương pháp bắt buộc từ dòng cần rà soát. Giữ `coveragePercent` dạng Decimal scale 2 (`100.00`), tránh `f64`.
- `%LAM > 0` cần UT `Accept` và `report_document` loại `Lamination` có `reportNo`. Thiếu chứng từ báo `Missing lamination report`. Không tự điền `laminationRequestNo`, `laminationRequestDate` hay `laminationResult`.

## WPS và import

- `wps_document` → `wps_revision` → `wps_file`. Mỗi mã có tối đa một revision `Approved`. Duyệt mới và chuyển bản cũ thành `Obsolete` trong cùng transaction. Sửa bản đã duyệt bằng cách clone sang Draft. Mối hàn chỉ liên kết qua `joint.wps_revision_id`. Dùng `wps_needs_review` cho hàng chờ rà soát.
- Số thập phân dùng dấu CHẤM. `rowErrors` trỏ đúng `SourceRow` trong file, header là dòng 1. Parser trả đủ lỗi trước khi ghi. Server ghi toàn bộ hoặc rollback, chia lô 200 dòng trong cùng transaction.
- UPDATE chỉ đụng cột có trong file. Thiếu cột thì cảnh báo, giữ dữ liệu cũ. Khi gán trong `ON CONFLICT DO UPDATE`, phân biệt nguồn `EXCLUDED` và bảng đích ở vế phải. PATCH cũng phải giữ khác biệt giữa trường vắng và giá trị xoá.
- Khóa UPSERT của Material là dự án + `heat_no`, Drawing là dự án + số + revision, Certificate là `welder_id` + code. Kiểm tra trước `idx_cert_issuer` toàn công ty. JointStage chỉ thêm một lần. Lọc chứng chỉ phải phân biệt thiếu status với status lạ.
