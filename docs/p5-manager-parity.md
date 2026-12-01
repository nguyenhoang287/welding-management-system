> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Manager parity — phần còn lại sau P5 (01/12/2026)

Nguồn tham chiếu: `archive/dotnet-20261130/src/WMS.Admin/**`. Rust: `rust/wms-manager/ui.rs`,
`rust/wms-manager/src/{core,service,platform}.rs`, `rust/wms-core/src/manager/access.rs`.

| Slice | Việc cần port | Trạng thái |
|---|---|---|
| Dashboard | 3 trend chart 14 ngày, 6 counter bổ sung, bảng active projects + failed sign-ins, meter CPU/RAM/đĩa | xong |
| Admin accounts | reset password, unlock, sửa display name (kèm audit + revoke session) | xong |
| Servers | bật/tắt dịch vụ PostgreSQL (permission + audit), refresh 15s, meter CPU/RAM/đĩa | xong |
| Members | tab "theo người dùng" (`projects_of_user`) | xong |
| Audit | filter entity + Enter-to-search trên tab app | xong |
| My account | display name, last login, nhóm quyền tiếng Việt + nhãn `users.manage` | xong |
| Nav | nhãn `users.manage`, refresh perm sau mỗi route change | xong |

Không port (đã chốt non-goal): setup wizard đầy đủ, Windows Service mode, auto-start, tự động đăng ký dịch vụ PostgreSQL (UAC).

Backend mới: `AdminDb::{update_admin(display_name), reset_admin_password, unlock_admin}` trên cả SQLite và PostgreSQL; `ManagerService::control_postgres`; `FailedSignIn.at`; `TrendChart`/`MeterBar` trong `wms-ui`; `TextInput.onkeydown`. Test SQLite `admin_reset_unlock_and_display_edit_are_audited_and_revoke_sessions` PASS.
Gate: `fmt/check/clippy -D warnings` PASS; `cargo test --workspace -j 2` **569 PASS / 0 fail** (wms-manager 50, wms-ui 3).
