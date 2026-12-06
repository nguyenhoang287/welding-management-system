# Kiểm chứng tay P3.3 — grid edit isolation

Mục đích: xác nhận refactor **không đổi hành vi** màn nhập liệu Excel-style sau khi tách `draft`
khỏi `ActiveCell`. Gate tự động chỉ chứng minh biên dịch; các bước dưới đây là phần phải bấm tay.

## Chuẩn bị

```powershell
# 1) API (cần ghi để thử lưu ô) — chạy ở cửa sổ riêng
$env:WMS_DATABASE_URL = 'postgres://wms:wms@127.0.0.1:5433/wms'
$env:WMS_BIND = '127.0.0.1:5233'
$env:WMS_MIGRATIONS_DIR = 'D:\MyProject\welding-management-system\db\migrations'
$env:WMS_ENABLE_WRITES = 'true'
C:\Users\NguyenHoang287\AppData\Local\Temp\opencode\wms-cargo-target\debug\wms-server.exe

# 2) Desktop
C:\Users\NguyenHoang287\AppData\Local\Temp\opencode\wms-cargo-target\debug\wms-desktop.exe
```

Đăng nhập, chọn dự án, mở **Data Control**. Lặp lại toàn bộ cho **Fit-up / Visual / NDT Request**
(3 workbook QC dùng cùng engine).

## Checklist

| # | Thao tác | Kỳ vọng |
|---|---|---|
| 1 | Click 1 ô editable | Ô có viền chọn, hiện đúng giá trị hiện tại của ô (không rỗng, không phải giá trị ô trước) |
| 2 | Gõ thêm vài ký tự | Chữ hiện ngay từng ký tự, không mất ký tự, không nhảy con trỏ về đầu |
| 3 | Enter | Lưu ô (toast "Saved." / "Saved on this computer…") và nhảy xuống ô dưới |
| 4 | Shift+Enter | Lưu và nhảy lên ô trên |
| 5 | Tab / Shift+Tab | Lưu và nhảy sang phải / trái |
| 6 | Escape khi đang gõ | Huỷ chữ vừa gõ, ô trở về giá trị gốc, không ghi gì |
| 7 | Gõ đè rồi click sang ô khác | Ô cũ tự lưu (blur), ô mới được chọn và hiện đúng giá trị của nó |
| 8 | F2 | Vào chế độ sửa, con trỏ ở cuối nội dung ô |
| 9 | Backspace trên ô chưa sửa | Vào sửa với nội dung rỗng |
| 10 | Delete trên ô chưa sửa | Xoá giá trị và lưu ngay ("Cleared.") |
| 11 | Mũi tên / Home / End khi **không** sửa | Di chuyển ô, không sửa nội dung |
| 12 | Ctrl+C trên 1 ô, rồi Shift+click chọn vùng, Ctrl+C | Copy đúng TSV như trước |
| 13 | Ctrl+V dán khối từ Excel | Dán nhiều ô, có toast; các ô read-only bị bỏ qua |
| 14 | Ctrl+D | Fill down từ ô phía trên / dòng đầu vùng chọn |
| 15 | Ô read-only (cột QC evidence) | Không gõ được, click chỉ chọn, không mở sửa |
| 16 | Sửa ô rồi **Refresh** trang | Giá trị mới hiện đúng sau khi tải lại |
| 17 | Gõ liên tục ~20 ký tự trong 1 ô | **Không giật** (đây là mục tiêu chính của P3.3) |
| 18 | Cuộn ngang sang pane phải rồi lặp #1–#5 | Hành vi giống pane trái |

## Nếu có lỗi

Ghi lại: màn hình nào (Data Control / Fit-up / Visual / NDT), bước số nào, và hành vi thực tế.
Rollback nhanh: `git checkout -- rust/wms-desktop/src/grid.rs rust/wms-desktop/src/data_control.rs rust/wms-desktop/src/qc_grid.rs`
(ba file này là toàn bộ thay đổi của P3.3).
