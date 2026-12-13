# Nâng cấp qua migration 0042

- Không chạy bản WMS cũ chưa có chốt chặn trên cơ sở dữ liệu đang sử dụng. Chốt nằm trong runner Rust; chạy riêng file SQL 0042 sẽ bỏ qua chốt.
- Lưu bản sao trước nâng cấp, gồm dump PostgreSQL và thư mục nội dung `WMS_FILE_ROOT`. Dùng bản sao biệt lập để kiểm tra dữ liệu và thử khôi phục.
- 0042 sẽ dừng nếu bất kỳ bảng `item`, `item_activity`, `weld_event`, `ndt_result`, `quality_event` còn dòng, hoặc nếu `punch_item.ndt_result_id` còn liên kết. Không xóa dữ liệu chỉ để vượt qua kiểm tra. Đối chiếu các bản ghi và khóa ngoại; lập phương án bảo toàn và kiểm tra đối chiếu số lượng trên bản sao trước khi chạy lại.
- Nếu 0042 đã được áp dụng, bản sửa không thể khôi phục các dòng cũ. Đối chiếu với bản sao trước 0042, không thay checksum hoặc chỉnh ledger để chạy lại.
