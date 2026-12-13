# WMS Manager và phân quyền dự án

[wms-manager](../rust/wms-manager/src/main.rs) là ứng dụng Dioxus Desktop và CLI trên Windows.
Manager đọc PostgreSQL qua `WMS_MANAGER_DATABASE_URL` hoặc `--postgres-url`. Ưu tiên biến môi trường để không đưa mật khẩu lên dòng lệnh.
Đọc [Settings](manager-settings-guide.md) khi thay đổi cấu hình và [quy tắc DB](../db/AGENTS.md) khi thay đổi schema.

## Hai kho tài khoản

| Phạm vi | Bảng | Khởi tạo lần đầu trên môi trường mới |
|---|---|---|
| Ứng dụng nghiệp vụ | `app_user`, `auth_session` | [wms-server](../rust/wms-server/src/bootstrap.rs) với `--bootstrap-admin admin` và `WMS_BOOTSTRAP_PASSWORD` |
| Quản trị | `admin_user`, `admin_session` | `wms-manager setup --username admin` và `WMS_MANAGER_PASSWORD` |

Bootstrap app chỉ chạy khi chưa có org và app_user. Setup manager áp migration admin và tạo SuperAdmin đầu tiên.
Sau khi đã đặt biến môi trường cho manager, mở giao diện bằng `dist\rust\manager\wms-manager.exe ui`.
Không dùng chung phiên của hai kho.

- [Luật tài khoản app](../rust/wms-core/src/security/account_rules.rs) dùng chung cho API và manager. Giữ Admin hoạt động cuối cùng trong từng tổ chức và chặn thao tác tự làm yếu tài khoản.
- [Quyền quản trị](../rust/wms-core/src/manager/access.rs) hợp nhất quyền từ vai trò và quyền gán trực tiếp trong catalogue. Không tự tắt chính mình, không vô hiệu hóa hay hạ SuperAdmin cuối còn hoạt động. Năm lần đăng nhập sai liên tiếp khóa 15 phút.
- Kiểm tra quyền ở thao tác trong [kho PostgreSQL](../rust/wms-manager/src/core/postgres/) kể cả khi UI đã ẩn nút. Giữ kiểm tra phiên, thu hồi phiên khi thay đổi quyền theo luật và ghi audit. Đọc thành viên cần `members.manage`, quản lý vai trò cần `roles.manage`.
- [Phiên Windows](../rust/wms-manager/src/platform/credentials.rs) dùng Credential Manager theo `WMS.Manager.Session.<sha256(data_dir\0postgres_url)>`. Remember dùng `CRED_PERSIST_SESSION`. Không tạo `session.json`. `--print-token` chỉ dành cho headless. Lỗi kết nối tạm thời không phải lý do xoá phiên đã lưu.
- [PgAdminStore](../rust/wms-manager/src/core/postgres.rs) giữ runtime trong `Mutex<Option<Runtime>>`. Drop runtime trên thread ngoài async context để tránh panic khi thoát.

## Phân quyền dự án

1. Đọc [0006_project_roles.sql](../db/migrations/0006_project_roles.sql). `project_member` nối user, dự án và `app_role`. `app_role_permission` lưu bản gán. Dùng [key vai trò ổn định](../rust/wms-core/src/security/project_role_keys.rs) khi tên hiển thị thay đổi.
2. Server tra dự án theo mã, `org_id` của người gọi và `deleted_at IS NULL`. Thiếu, khác org hoặc đã xoá trả 404 kể cả khi là Admin. Giữ `pm.org_id = p.org_id` và kiểm tra org của dự án trong change feed.
3. [permission_gate](../rust/wms-server/src/permission_gate.rs) nạp map một lần mỗi request có mã dự án. Với route theo id, nạp sau khi tìm đúng project. `ensure` xét membership rồi quyền lẻ. Operator thiếu một trong hai nhận 403. Admin có quyền trong tổ chức theo luật core.
4. [Catalogue quyền dự án](../rust/wms-core/src/security/project_permissions.rs) quyết định key hợp lệ và key đang cưỡng chế. Không trao quyền qua key lạ hoặc reserved. Thêm key phải kiểm tra [giao diện manager](../rust/wms-manager/src/ui/support.rs), [lọc khi lưu](../rust/wms-manager/src/core/postgres/roles.rs), handler, test và **migration seed mới**. Tham khảo [0008](../db/migrations/0008_joint_production.sql) và [0023](../db/migrations/0023_weld_pipeline_handshake.sql).

## Vận hành và backup

- [Settings](../rust/wms-manager/src/ui/pages/settings_page.rs) và kho ghi dùng [validate_config](../rust/wms-core/src/manager/config.rs). Cấu hình lưu trong `admin_state`. Với CLI `config`, khai rõ `--pgdata`, `--db-host`, `--db-port`, `--db-username`, `--db-name`.
- [Service](../rust/wms-manager/src/service.rs) chỉ điều khiển tiến trình thuộc manager. Khởi chạy ẩn, kiểm tra PID và danh tính trước khi dừng. Ghi `server.shutdown` qua `WMS_SHUTDOWN_FILE`. Server có 10 giây drain từ lúc nhận tín hiệu. Manager chờ 15 giây trước khi buộc dừng. Audit `server.stop` ghi `graceful=true|false`.
- Giữ ba nhãn readiness `Ready`, `Ready with warning`, `Not ready`. `NotJudged` dành cho QC.
- [Backup](../rust/wms-core/src/manager/backup.rs) và PGDATA không được trùng hoặc chứa nhau. Kiểm tra SHA-256 và lịch sử trong [backup_history](../db/migrations-admin/0002_manager_backup_history.sql). Chỉ thử restore sang clone. Giữ nguyên việc từ chối restore production và đổi DB đang chạy.

## Kiểm tra từ gốc repo

Theo [môi trường kiểm thử](../AGENTS.md), dùng DB thử đã migrate. Sau khi sửa UI manager, kiểm tra app thật và đóng gói lại manager.

```powershell
cargo test --manifest-path rust/Cargo.toml -p wms-core -p wms-manager
cargo test --manifest-path rust/Cargo.toml -p wms-server --test users_contract --test org_fence
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/build-rust-release.ps1 -Package manager -Configuration Release
```
