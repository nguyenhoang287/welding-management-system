# PostgreSQL 17 · Quy tắc migration

Đọc [hướng dẫn gốc](../AGENTS.md) trước khi sửa. Schema thực tế do các file SQL theo thứ tự và hai runner dưới đây quyết định.

| Phạm vi | Nguồn | Ledger và cách nạp |
|---|---|---|
| Nghiệp vụ | [migrations/](migrations/) | [wms-server](../rust/wms-server/src/migrations.rs) đọc file từ `WMS_MIGRATIONS_DIR` khi khởi động hoặc `--migrate`, ghi `schema_migration` |
| Quản trị | [migrations-admin/](migrations-admin/) | [wms-manager](../rust/wms-manager/src/core/postgres/migrations.rs) nhúng SQL bằng `include_str!`, khai báo theo thứ tự trong `PG_MIGRATION_FILES`, ghi `admin_schema_migration` |

## Thêm thay đổi

1. Chọn đúng ledger. Thêm file mới theo số tiếp sau file cuối trong thư mục tương ứng, dạng `NNNN_ten_thay_doi.sql`. Giữ UTF-8, LF và comment tiếng Việt. Checksum tính theo nội dung nên không sửa, đổi tên hoặc đổi xuống dòng của file đã chạy.
2. Runner quản lý transaction và khóa. Không tự `BEGIN;`, `COMMIT;` hay `ROLLBACK;`. Dùng guard `IF NOT EXISTS` hoặc `IF EXISTS` phù hợp. Với SQL admin, thêm cả khai báo trong runner rồi build lại manager.
3. SQL trong repository phải bind giá trị và đọc theo tên cột. Timestamp dùng `timestamptz` UTC, ngày thuần dùng `date` / `chrono::NaiveDate`, số đo dùng `numeric` / `Decimal`. Kiểm tra phạm vi org, soft delete, index và khóa ngoại khi thêm truy vấn.
4. Đối chiếu [quyền dự án](migrations/0006_project_roles.sql), [phân tách org](migrations/0021_org_boundary.sql) và [quy tắc nghiệp vụ](../rust/wms-core/AGENTS.md) khi liên quan. [0042](migrations/0042_drop_deprecated_tables.sql) đã bỏ `item`, `item_activity`, `weld_event`, `ndt_result`, `quality_event`. Dùng `joint`, `weld_map_row`, `joint_stage_event`, `qc_inspection_result` và `qc_repair` cho dữ liệu hiện hành.

Migration 0042 không được tự động áp dụng khi còn bản ghi hoặc liên kết NDT cũ.
Xem [hướng dẫn nâng cấp 0042](../docs/upgrade-0042.md) trước khi nâng cấp DB có dữ liệu.

## Xác minh

- Chỉ dùng DB thử đã xác định. `WMS_ENABLE_WRITES=false` điều khiển route nghiệp vụ. Server vẫn áp migration khi khởi động.
- Trên DB trống, từ gốc repo đặt `WMS_DATABASE_URL` và `WMS_MIGRATIONS_DIR` trỏ đúng DB và thư mục server. Chạy `cargo run --manifest-path rust/Cargo.toml -p wms-server -- --migrate` hai lần. Lần đầu có migration mới, lần sau báo `already up to date`. Đối chiếu [CI](../.github/workflows/ci.yml).
- Với admin, dùng `WMS_MANAGER_DATABASE_URL` và `cargo run --manifest-path rust/Cargo.toml -p wms-manager -- migrate`. Test manager và server dùng `WMS_TEST_CONNECTION` trỏ DB thử, tài khoản cần tạo được database tạm.
- Số bảng ở gốc gồm ledger server, loại trừ bảng admin. Cập nhật cả hai README và AGENTS gốc khi đổi mốc. Chạy `python scripts/check-baseline.py --quick`, sau đó kiểm tra đầy đủ theo hướng dẫn gốc.
