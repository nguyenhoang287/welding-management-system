# Đồng bộ desktop và API

Áp dụng khi sửa cache, outbox, change feed hoặc thêm endpoint. Đọc [hợp đồng API](api-contract.md) §1.7, §5.1 và §5.4.
PostgreSQL giữ dữ liệu nghiệp vụ. SQLite lưu lệnh chờ và các bản đọc gần nhất theo người dùng. Một process desktop dùng chung client và kho qua [AppServices](../rust/wms-desktop/src/window.rs).

## Ghi qua outbox

1. Đóng gói lệnh JSON một lần. Dùng [resource_keys](../rust/wms-sync/src/resource_keys.rs) để xác định thứ tự, [origin](../rust/wms-sync/src/origin.rs) để nhận diện server. Gắn origin bằng `stamp_entry` trước khi lưu. Mỗi thao tác giữ nguyên method, path, bytes và `Idempotency-Key` trên mọi lần thử.
2. Lưu vào [SyncStore](../rust/wms-sync/src/lib.rs) rồi gọi [drain_outbox](../rust/wms-api/src/outbox.rs). Không gọi thẳng create từ màn hình. Xác thực, file, import/export cần online. Hàng chờ tối đa 1.000 lệnh, không bỏ lệnh cũ để nhận lệnh mới.
3. Drain từ chối lệnh thiếu hoặc sai origin. Một khóa drain cho mỗi client. Đọc lại trạng thái chặn từ kho mỗi lượt. Gửi tuần tự theo `resource_key`, tối đa bốn nhóm độc lập song song. Một lỗi của dòng A không cho phép lệnh sau vượt nó.
4. [app.rs](../rust/wms-desktop/src/app.rs) kiểm tra kết nối và drain sau khi vào dự án và theo nhịp 20 giây. Theo dõi [hàng chờ](../rust/wms-desktop/src/pending.rs). Khi đăng xuất hoặc hết phiên, xoá cache, hàng chờ, cursor và đóng cửa sổ phụ.

| Phản hồi | Xử lý theo [luật retry](../rust/wms-sync/src/rules.rs) |
|---|---|
| Thành công | Xoá cache liên quan, đánh dấu gửi xong |
| DELETE trả 404 | Đã đạt trạng thái mong muốn, đánh dấu xong |
| Lỗi đường truyền | Lên lịch thử lại, ngừng phát thêm trong lượt này |
| 408, 425, 429, 5xx | Chặn các lệnh sau cùng dòng. Thử lại sau 1, 5, 15, 60 rồi 300 giây. Ngưỡng 50 lần |
| 409 `idempotency_key_reuse` | `Failed`, không tự đổi key và không mở chọn ghi đè |
| 409 xung đột version | `Conflict`, giữ dữ liệu conflict và chờ người dùng xử lý |
| Từ chối nghiệp vụ hoặc hết lượt thử | `Failed`, hiển thị lý do. Không tự gửi lại cùng dữ liệu |

## Đọc và xoá cache

- [cached_get](../rust/wms-api/src/outbox.rs) chỉ phục vụ bản đã lưu khi lỗi đường truyền hoặc timeout. Hiện thời điểm lưu. Chuyển nguyên lỗi HTTP về UI, kể cả 403, 404 và 500. Kiểm tra `is_cacheable_get` trước khi lưu. Giới hạn 2 MiB mỗi payload, 300 bản và 40 MiB cho kho.
- Khi thêm collection hoặc endpoint, viết test [key_for và invalidate_for](../rust/wms-sync/src/cache_keys.rs) cùng nhau. Query được sắp thứ tự. Xoá cả danh sách, chi tiết, URL toàn cục và các view tổng hợp bị ảnh hưởng. Truyền project code nếu URL chỉ có id.
- Mỗi ghi theo dự án phải làm mới dashboard. Certificate và task là dữ liệu công ty, có thể ảnh hưởng nhiều dashboard. Khi sửa QC, kiểm tra cả QC Grid, Data Control và Weld Summary.
- [SQLite](../rust/wms-storage/src/lib.rs) phải escape `%`, `_` và ký tự escape khi xóa bằng prefix `LIKE`. Test mã dự án gần giống nhau để phát hiện xoá lan.

## Change feed

[Server](../rust/wms-server/src/changes.rs) cung cấp `GET /api/v1/changes` và `GET /api/v1/projects/{code}/changes`.
Feed báo khóa và trạng thái xóa, không trả dữ liệu để ghi đè bản nháp. Vòng nền 20 giây kéo feed theo công ty và dự án đang mở. Checkpoint SQLite tách theo server, tài khoản và phạm vi; không thay đổi outbox.

- Data Control, Fit-up, Visual và Weld Summary làm mới lưới tại chỗ, giữ bộ lọc và hoãn trong lúc nhập ô. Dashboard tự tải lại. Các màn còn lại chỉ đưa lời nhắc làm mới, không tự đóng biểu mẫu.
- Lỗi đường truyền không tiến checkpoint. Khi kết nối lại, đọc tiếp các trang và vô hiệu hóa đúng bộ đệm. Giữ vùng chồng lấp hai phút và loại trùng thông báo đã thấy để không bỏ lỡ giao dịch commit muộn.

- Giữ thứ tự trong [catalogue](../rust/wms-server/src/changes/catalogue.rs) vì vị trí bảng thuộc cursor. Thêm nguồn mới ở cuối, khai đúng quyền và cờ append-only. Giữ điều kiện org ở project và membership. Sau khi qua quyền dự án, bỏ qua entity thiếu quyền xem.
- [Cursor](../rust/wms-sync/src/change_cursor.rs) là base64url không padding của `v1|ticks|tableOrder|id`. Một tick bằng 100 ns từ 0001-01-01 UTC. Trong một lượt, theo `nextCursor` đến khi hết trang. Nếu phải dừng do giới hạn mỗi lần poll, chỉ lưu cursor của trang đã xử lý; lưu mốc server khi đã đọc xong.
- Lùi `since` hai phút khi bắt đầu lượt sau vì PostgreSQL đóng dấu thời gian ở đầu transaction. Không ghi đè cursor đã lưu bằng mốc lùi, không dùng giá trị `updated_at` lớn nhất làm cursor.

## Kiểm tra từ gốc repo

Chạy diễn tập hai hồ sơ SQLite trên WMS Server và PostgreSQL khởi tạo mới, không dùng dữ liệu thật:

```powershell
pwsh -NoProfile -File rust/scripts/verify-desktop-sync.ps1
```
Thêm -RegisterContracts để kiểm ghi vật tư và bản vẽ, hoặc -WorkspaceChecks để kiểm cả workspace trên chính cụm PostgreSQL giả.

```powershell
cargo test --manifest-path rust/Cargo.toml -p wms-sync -p wms-api -p wms-storage
cargo test --manifest-path rust/Cargo.toml -p wms-server --lib changes::
cargo test --manifest-path rust/Cargo.toml -p wms-server --test org_fence
```

Dùng DB thử theo [AGENTS.md](../AGENTS.md). Khi sửa UI, thử mất mạng sau khi đọc, lưu rồi mở lại, khôi phục kết nối và kiểm tra chỉ ghi một lần. Thử một dòng xung đột cạnh một dòng độc lập, đổi server và đăng xuất.
