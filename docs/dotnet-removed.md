# Xoá toàn bộ C#/.NET — 01/12/2026

Theo lệnh dọn dẹp sau P5 cutover, repo chuyển sang **Rust-only**.

## Đã xoá

- `src/` (WMS.Domain, WMS.Application, WMS.Web.UI) và `tests/` (WMS.Domain.Tests, WMS.Web.UI.Tests)
- `archive/dotnet-20261130/` — toàn bộ nguồn Server/Desktop/Admin/legacy đã archive
- `WMS.sln`, `Directory.Build.props`, `Directory.Packages.props`
- Script .NET: `build.ps1`, `build-desktop.ps1`, `build-server.ps1`, `dev-fast.ps1`,
  `restore-dotnet.ps1`, `test.ps1`, `setup-machine.ps1`
- Binary rollback: `dist/server` (328 MB), `dist/desktop` (165 MB), `dist/wms-desktop-0.1.0.zip`

Tổng: 0 file `.cs`, 0 file `.csproj` còn lại trong working tree (`git ls-files` khớp).

## Vẫn giữ

- Golden export (XLSX/PDF/DOCX) trong `rust/wms-file/tests/golden` và `rust/wms-server/tests/golden`
  là bằng chứng parity, không phải mã nguồn C#. Script `verify-doc-golden.py` /
  `verify-report-golden.py` vẫn dùng chúng.
- Comment trong `wms-core`/`wms-server`/`wms-sync` nhắc luật cũ để giải thích WHY; không có
  dependency runtime nào tới C#.
- Git history local vẫn có toàn bộ nội dung đã xoá (`6f58627` và các commit trước đó).
  **Không tự restore**; chỉ khôi phục khi được yêu cầu rõ ràng.

## Hệ quả

- Không còn đường rollback .NET: rollback giờ là tắt flag ghi Rust hoặc quay lại commit cũ.
- Gate chỉ còn Rust: `fmt → check → clippy -D warnings → test -j 2`; CI Rust-only.
- `python scripts/verify-api.py http://127.0.0.1:5233` thay cho cổng 5232 cũ.
- Non-goal vẫn giữ nguyên: setup wizard, Windows Service mode, auto-start, đăng ký dịch vụ
  PostgreSQL qua UAC.
