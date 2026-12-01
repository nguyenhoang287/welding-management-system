> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# P5 cutover / archive — 01/12/2026

User authorization: explicit message "tôi cho phép chuyển đổi phần P5 cutover/archive".

## P5-S1 — freeze gate (bằng chứng)

| Gate | Kết quả |
|---|---|
| `cargo fmt --check` / `check` / `clippy -D warnings` | PASS |
| `cargo test --workspace` | **568 PASS / 0 fail** |
| `dotnet build WMS.sln` (trước archive) | 0 warning / 0 error |
| `dotnet test` Domain / Admin / Web.UI | 668 / 108 / 91 PASS |
| `wms-shadow-smoke` .NET 5232 ↔ Rust 5234 | **TOTAL 0 / 33** |
| cross-auth / idempotency / register-write / QC smoke trên Rust 5233 | ALL PASS |
| `verify-report-golden.py` | GOLDEN OK 5/5 |
| `verify-doc-golden.py` | DOC/DOCX GOLDEN OK |

Trước gate, P5-S1 còn 2 endpoint .NET chưa có Rust (`GET /drawings/{id}`,
`GET /projects/{code}/joint-production/events`) và 6 route import + PUT field-sets
chưa có test DB-gated. Đã đóng hết trong đợt 11; xem `docs/rust-cutover-matrix.md`.

Các lỗi thật phát hiện và sửa khi đóng gate:
- `wms-file::cell_text` trả serial Excel thay vì ISO date → template do Rust xuất bị chính Rust từ chối.
- Certificate import so tên đã chuẩn hoá trong khi .NET so tên thô không phân biệt hoa/thường.
- Weld-map import dùng tên field làm tên cột SQL → 500; có `db_column` mapping.
- QAC mapping revision là literal `weldmap-v1`; giờ là pure rule khớp `map-a4ebe409d742` của .NET.
- `PasswordRules.Validate` và `TaskDueRules.TryParseDueDate` lệch UTF-16 / padding.

## P5-S2 — cutover traffic

- Build release từ working tree: `rust/scripts/build-rust-release.ps1 -Package all -Configuration Release`.
  `dist/rust/{server,desktop,manager}` được làm mới; launcher nhận `-EnableWrites` và `-WriteModules`.
- Rust server production: `dist/rust/server/wms-server.exe`, bind `127.0.0.1:5233`,
  `WMS_ENABLE_WRITES=true`, `WMS_WRITE_MODULES=materials,production,registers,workforce,projects,accounts,tasks,notifications,attachments,qc`,
  `WMS_ENABLE_EXPORT_LOGGING=true`, migrations đọc từ `dist/rust/server/migrations`.
- Bằng chứng write route-mounted: `POST /api/v1/projects/SAMPLE-20261130/materials` không token → **401** (không phải 405).
- .NET server 5232 dừng lại; chỉ còn làm rollback (`dist/server`, `dist/desktop`).

## P5-S3 — archive (không xoá cứng)

Di chuyển vào `archive/dotnet-20261130/`: `src/WMS.Server`, `src/WMS.Desktop`,
`src/WMS.Admin`, `tests/WMS.Server.Tests`, `tests/WMS.Admin.Tests`, `legacy/`.
`WMS.sln` bỏ 5 project entry; `dotnet build WMS.sln` sau archive vẫn 0 error,
Domain 668 / Web.UI 91 PASS. `scripts/restore-dotnet.ps1` khôi phục source khi cần rollback.

### Gap sản phẩm còn tồn tại (không chặn API cutover)

~~Manager Rust chưa bằng WMS.Admin ở: 3 trend chart/5 counter/2 bảng dashboard,
reset/unlock admin + đổi display name, điều khiển dịch vụ PostgreSQL trên UI,
tab Members-theo-user, filter entity + Enter-to-search trên Audit.~~ **Đã đóng
01/12/2026** — xem `docs/p5-manager-parity.md` và "Đợt 12" trong
`docs/rust-cutover-matrix.md`.

Setup wizard đầy đủ / Windows Service / auto-start vẫn là non-goal (đã chốt).

### Gap còn lại (đo 02/12/2026)

Server Rust phục vụ **109 operation** — đúng bằng bề mặt API của server .NET, **0
regression**. Nhưng hợp đồng `docs/api-contract.md` §6 mô tả **192** endpoint: **83**
còn lại là contract-only, chưa có route (server .NET cũng chưa bao giờ có). Phần lớn
có sẵn bảng trong DB — `itp_document`, `hse_event`, `item`, `ndt_result`,
`assignment`, `blob`, `milestone`… Danh sách theo nhóm: `docs/api-contract.md` §6.
