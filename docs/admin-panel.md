> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# WMS Admin Panel — quản trị server, dashboard, phân quyền theo dự án

Panel quản trị chạy **trên máy Windows chính** (máy chạy PostgreSQL + API `WMS.Server`).
Mặc định nó mở **chỉ trên loopback** — `http://127.0.0.1:5240` — nên cửa sổ WPF nhúng
WebView2 chạy bình thường mà **không có cổng nào mở ra LAN**. Muốn mở cho máy khác dùng
HTTPS (xem "Binding & HTTPS" bên dưới). Hoàn toàn tách biệt với app thao tác (desktop/mobile):
tài khoản riêng, phiên riêng, phân quyền riêng.

## Ba năng lực

| Năng lực | Ghi chú |
|---|---|
| **Bật/tắt server** | Start/Stop/Restart tiến trình `WMS.Server` (theo PID lưu trong DB — panel restart vẫn giữ quyền tắt), start/stop dịch vụ Windows PostgreSQL, CPU/RAM/đĩa máy chủ. |
| **Dashboard** | Trạng thái API/PostgreSQL/máy, số liệu dự án (welder, mối hàn, bản vẽ, NDE, punch…), biểu đồ 14 ngày, feed đăng nhập sai. |
| **Tài khoản & phân quyền** | Hai kho tách biệt: `admin_user` (panel) và `app_user` (app thao tác). Vai trò dự án gán **theo từng dự án** — cùng một người, dự án này vai trò X, dự án kia vai trò Y — và WMS.Server **cưỡng chế thật** trên từng request. |

## Mô hình phân quyền theo dự án

- **Vai trò** (`app_role`) = gói quyền có tên. Seed sẵn 6 vai trò: Trưởng dự án,
  Kỹ sư, QC, Thợ hàn, Người xem, Thao tác viên (chuyển đổi từ quyền cũ).
- **Thành viên** (`project_member`) = người này, ở dự án này, giữ vai trò này.
  Không có dòng ⇒ không thấy dự án.
- **Cưỡng chế**: `WMS.Server` đọc (người → dự án → vai trò → quyền) trên MỖI request
  qua `ProjectPermissionGate`. App desktop/mobile **không phải sửa code** — thiếu
  quyền thì API trả 403, UI hiện thông báo lỗi sẵn có.
- Catalogue quyền là CODE (`WMS.Domain.Security.ProjectPermissions`), bản gán là
  bảng. Key lạ trong bảng bị bỏ qua khi kiểm tra — không bao giờ trao quyền vía.

### Tài khoản admin (panel)

- Quyền hiệu dụng = quyền **vai trò** ∪ quyền **gán trực tiếp**; SuperAdmin có mọi
  quyền ngầm.
- Guard: không tự tắt chính mình; SuperAdmin còn hoạt động **cuối cùng** không thể
  bị tắt/hạ cờ (đếm trước, hạ sau).
- Đăng nhập sai 5 lần liên tiếp ⇒ khoá 15 phút.

## Đóng gói thành MỘT bản exe CỬA SỔ (cùng mở, cùng đóng)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-server.ps1
```

Kết quả: `dist\server\` — **một bản duy nhất, KHÔNG cần mở trình duyệt**:

- `WMS.Admin.exe` (~186 MB, self-contained) — double-click: **cửa sổ "WMS Admin"** mở
  (WPF + WebView2 nhúng giao diện panel), Kestrel chạy trong tiến trình trên
  `http://127.0.0.1:5240` (loopback — **không** mở ra LAN theo mặc định),
  `AutoStartServer` bật WMS.Server (5232).
- `wms-server\WMS.Server.exe` — payload do panel điều khiển.
- `setup-machine.ps1` — helper nâng quyền cho trợ lý thiết lập (dưới đây).
- `logs\panel.log` — log khởi động (exe là WinExe nên không có console).

**Cùng đóng**: bấm X cửa sổ → xác nhận → WMS.Server dừng trước, panel sau. Muốn
chạy không cửa sổ (service/tự động): `WMS.Admin.exe --headless`. Copy nguyên
thư mục đi máy khác vẫn chạy (ExePath tương đối).

## Tự cài môi trường trên thiết bị mới — `/setup`

Mở `http://127.0.0.1:5240/setup` (ẩn danh) trên máy chưa có gì, wizard dẫn qua:

1. **PostgreSQL**: chưa cài → tải + cài PostgreSQL 17 tự động (winget hoặc bộ cài
   EDB unattended, cần quyền admin + internet); cài rồi nhưng chạy thủ công →
   đăng ký dịch vụ Windows. UAC hiện trên màn hình — bấm Yes.
2. **Database**: nhập mật khẩu postgres → tạo role `wms` + database `wms`.
3. **Schema + admin**: chạy migrations (server: gọi `wms-server\WMS.Server.exe
   --migrate`; panel: runner riêng) → tạo SuperAdmin đầu tiên.

Khóa an toàn: đã có tài khoản admin là wizard khóa vĩnh viễn — không thể dùng
/setup cài backdoor. Nút "Đăng ký dịch vụ PostgreSQL" cũng có trên trang Server
(cho máy đang chạy như máy dev).

## Ghi nhớ đăng nhập

Checkbox "Ghi nhớ đăng nhập" (mặc định bật): phiên kéo dài **30 ngày** — mở lại
app vào thẳng. Tên đăng nhập prefill qua localStorage của cửa sổ. **Mật khẩu
không lưu ở đâu cả** — thứ được ghi là phiên (hash trong DB); đổi mật khẩu/tắt
tài khoản/thu hồi phiên là chức năng này tắt ngay.

## Chạy lần đầu (dev, từ mã nguồn)

```powershell
# 1. Tạo bảng vai trò dự án + chuyển dữ liệu project_access cũ (không ai mất quyền)
#    Server Rust tự áp migration lúc khởi động — không có lệnh --migrate riêng.
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/start-rust-server.ps1 `
  -DatabaseUrl "postgresql://wms:wms@127.0.0.1:5433/wms"

# 2. Tạo bảng của panel (ledger riêng: admin_schema_migration)
#    Manager Rust nhúng db/migrations-admin — cũng tự áp lúc chạy.

# 3. Trao "chìa khoá đầu tiên" — một SuperAdmin.
#    Mật khẩu qua biến môi trường, KHÔNG nằm trên argv (nó đọc được từ process list).
$env:WMS_MANAGER_PASSWORD = "<mat-khau>"; # xoá biến sau khi dùng
dist\rust\manager\wms-manager.exe setup --username admin

# 4. Chạy manager (UI) và server
dist\rust\manager\wms-manager.exe
powershell -NoProfile -ExecutionPolicy Bypass -File rust/scripts/start-rust-server.ps1 `
  -DatabaseUrl "postgresql://wms:wms@127.0.0.1:5433/wms" -EnableWrites
```

Mở manager, đăng nhập bằng tài khoản vừa tạo.

> **Lịch sử:** bản này từng hướng dẫn `dotnet run --project src/WMS.Admin`.
> Repo Rust-only từ 01/12/2026 (xem [`dotnet-removed.md`](./dotnet-removed.md)) nên
> các lệnh đó không còn chạy được.

## Binding & HTTPS (SEC-03)

Panel là **cửa quản trị**: mở nó ra mạng là mở một cửa mà chỉ có mật khẩu chắn.
Vì thế mặc định đã đổi từ `http://0.0.0.0:5240` (mọi máy trong LAN đọc được, mật khẩu
đi dạng rõ) sang:

```json
"Urls": "http://127.0.0.1:5240",
"Admin": { "AllowRemoteHttp": false }
```

Ba mức, do `WMS.Admin.Security.PanelBindingPolicy` quyết định **trước khi Kestrel mở cổng**:

| Cấu hình `Urls` | Kết quả |
|---|---|
| `http://127.0.0.1:5240` (mặc định), `http://localhost:…`, `http://[::1]:…` | Chạy bình thường. Cookie `SameAsRequest` (cookie `Secure` sẽ không bao giờ được gửi lại qua HTTP → không đăng nhập được). |
| `https://…` (bất kỳ host) | Chạy. Cookie `Secure` = `Always` — trình duyệt từ chối gửi nó qua một lần downgrade HTTP. |
| `http://0.0.0.0:…`, `http://*:…`, `http://+:…`, `http://<IP-LAN>:…`, `http://<tên-máy>:…` | **TỪ CHỐI khởi động** (`BINDING-REFUSED`): không mở cổng nào, thông báo nêu đúng URL sai và hai cách sửa, ghi cả `logs\panel.log` lẫn hộp thoại (exe là WinExe, không có console). |
| Cùng cấu hình trên + `"Admin": { "AllowRemoteHttp": true }` | Chạy, nhưng **cảnh báo mạnh mỗi lần khởi động**: mật khẩu đi trên mạng ở dạng rõ. Chỉ dùng khi có TLS đứng trước panel. |

- **Không tự triển khai TLS.** Muốn truy cập từ máy khác, hãy cấu hình certificate
  Kestrel (`Kestrel:Endpoints:…:Certificate`) hoặc đặt panel sau một reverse proxy
  TLS. Panel chỉ *từ chối giả vờ* rằng HTTP ra LAN là ổn.
- Cửa sổ WPF luôn trỏ vào endpoint **loopback** khi có (`PreferredLocalUrl`), nên
  bind thêm một địa chỉ LAN không làm cửa sổ đi vòng qua mạng — và với HTTPS thì
  cửa sổ không phải tin một certificate nó chưa được bảo.
- `scripts/build-server.ps1` ghi `Urls` loopback vào `appsettings.json` của bản
  publish, và chỉ ghi đè khi file còn trống / còn giá trị `0.0.0.0` cũ — cấu hình
  HTTPS do người vận hành đặt được giữ nguyên.

## Quyền hiệu dụng là câu trả lời TƯƠI (SEC-01)

`AdminContext` trước đây đọc tài khoản + quyền **một lần cho cả phiên circuit** và
giữ nguyên. Circuit Blazor Server sống hàng giờ, nên thu hồi `admins.manage` lúc
10:00 vẫn dùng được tới khi đóng tab; cờ SuperAdmin bị hạ cũng vậy.

Hiện tại:

- Mỗi lần `PanelGuard.EnsureAsync` kiểm tra, tài khoản và quyền được đọc **thẳng từ
  bảng** (`SnapshotFreshAsync`) — hàng rào của một thao tác ghi không bao giờ đọc
  snapshot cũ. SuperAdmin bypass cũng đọc từ dòng vừa đọc, không từ bộ nhớ.
- Đường *render* (NavMenu, danh sách nút) dùng cache có **trần 30 giây**
  (`AdminContext.CacheLifetime`); NavMenu đọc lại mỗi lần điều hướng.
- `AdminUsersService.UpdateAsync` **thu hồi mọi phiên của tài khoản đích** khi cờ
  active / SuperAdmin / tập vai trò / tập quyền trực tiếp thay đổi (`RevokeAllForUser`)
  — người vừa mất quyền là người dễ dùng nó nhất.
- Không có đệ quy: guard đọc dòng + hai bảng gán rồi so sánh, không render, không
  gọi lại guard.

## Đọc dữ liệu thành viên có hàng rào (SEC-06)

`Members.razor` từng `@inject WorkspaceRepository` và đọc **thẳng** danh sách
`app_user` (kèm `failed_attempts`, `locked_until`, mã dự án) cùng toàn bộ
`app_role` — nên một tài khoản panel **không có** `members.manage` vẫn đọc được.
Nay:

- Trang chỉ gọi `MembersService`; mọi phương thức đều `EnsureAsync(members.manage)`,
  kể cả `ProjectsOfUserAsync` (trước đây không guard và còn là hàm đồng bộ).
- Service trả **projection tối thiểu**: `OperatorUserLiteRecord` (id, username,
  tên hiển thị, đang hoạt động) và `AppRoleLiteRecord` (id, tên) — không counter
  khoá, không ngày đăng nhập, không danh sách quyền.
- Từ chối được hiển thị (`NoPermission`), không biến thành danh sách rỗng.

## Chặn `ExtraArgs` leo thang quyền (SEC-10)

`WmsControl:ExtraArgs` đi vào **command line của tiến trình panel tự bật, bằng quyền
của panel**. Trước đây nó là chuỗi tự do ghép vào `Arguments`. Nay:

- **Allow-list**, không phải block-list: chỉ `--urls`, `--environment`, `--contentRoot`
  (mỗi cái có value được kiểm tra — `--urls` phải là http(s), `--environment` chỉ
  chữ/số/`-`/`_`, `--contentRoot` phải tuyệt đối và tồn tại).
- `--create-admin`, `--username`, `--password`, `--display-name`, `--migrate`, và các
  dạng ngắn `-u`/`-p`/`--login`/`--pwd` bị **từ chối theo tên** kèm lý do.
- Value được truyền qua `ProcessStartInfo.ArgumentList` (mỗi phần tử là một argv),
  không ghép chuỗi — không còn quoting nào để lách.
- **`ExePath` chỉ nhận `WMS.Server.exe` hoặc `WMS.Server.dll`** — kiểm tra lúc LƯU và
  lúc BẬT (file cấu hình sửa tay vẫn bị chặn). `WorkingDirectory` phải là thư mục
  tồn tại; rỗng = thư mục chứa file.
- Audit ghi **hình dạng** tham số (`--urls <value>`), không ghi value — quy tắc
  không có ngoại lệ.

## Bật/tắt WMS.Server từ panel

Sửa cấu hình **ngay trong panel**: menu **⚒ Cấu hình** (cần quyền `servers.control`)
— đổi các trường rồi bấm Lưu; thay đổi có hiệu lực ngay và được ghi vào
`appsettings.json` cạnh file exe (giữ nguyên sau restart). Nút **🔍 Tự động dò**
tìm sẵn WMS.Server trên máy theo 3 nguồn: tiến trình đang chạy (đáng tin nhất),
build Debug/Release trong repo, và file đặt cạnh panel — bấm một ứng viên để điền.

> Màn Settings của **manager Rust** kiểm bằng bộ luật khác (đường dẫn tuyệt đối,
> đuôi `.exe`/`.dll` chữ thường, allow-list `--urls/--environment/--contentroot`).
> Hướng dẫn từng ô + bảng tra lỗi: `docs/manager-settings-guide.md`.

```json
"WmsControl": {
  "ApiUrl": "http://127.0.0.1:5232",
  "ExePath": "D:\\deploy\\wms\\WMS.Server.exe",
  "PostgresServiceName": "postgresql-x64-17"
}
```
(Sửa tay file vẫn được — hai đường ghi chung một nguồn.)

- `ExePath` trỏ tới file `.exe` (self-contained) hoặc `.dll` (chạy bằng `dotnet`),
  và **chỉ** `WMS.Server.exe` / `WMS.Server.dll` được chấp nhận — file khác sẽ chạy
  bằng quyền của panel nên bị từ chối. Rỗng ⇒ panel chỉ báo trạng thái, không bật/tắt được.
- `ExtraArgs` chỉ nhận `--urls`, `--environment`, `--contentRoot`; mọi tham số khác
  (`--migrate`, `--create-admin`, tham số tài khoản…) bị từ chối. Chi tiết: mục
  "Chặn `ExtraArgs` leo thang quyền".
- Panel chỉ tắt được tiến trình **do panel bật**. Nếu WMS.Server chạy như Windows
  service hoặc bật tay, trang Server sẽ nói rõ điều đó thay vì giả vờ điều khiển.
- Start/stop dịch vụ PostgreSQL cần panel chạy với **quyền Administrator** — thiếu
  quyền thì lỗi được hiển thị rõ kèm hướng dẫn.
- Tắt WMS.Server sẽ ngắt phiên mọi người đang dùng app (dữ liệu trong PostgreSQL
  không mất). Nút Tắt yêu cầu xác nhận hai lần bấm.

## Bản vẽ schema

- `db/migrations/0006_project_roles.sql` — `app_role`, `app_role_permission`,
  `project_member` + seed 6 vai trò + tự chuyển `project_access` cũ.
- `db/migrations-admin/0001_admin.sql` — bảng `admin_*` của panel
  (user, role, session, audit, state), ledger riêng.
- `db/migrations-admin/0002_manager_backup_history.sql` — bảng `backup_history`
  cho lịch sử backup của **wms-manager Rust** trên cùng PostgreSQL panel (28/11/2026).
  Ledger vẫn là `admin_schema_migration`; `actor_id` không khóa ngoại sang
  `admin_user` — bằng chứng backup phải sống lâu hơn tài khoản tạo nó.
  Chi tiết: [`rust-desktop-server-plan.md`](./rust-desktop-server-plan.md) §Rust-4.

## Manager Rust (`wms-manager`) — cùng kho admin, CHƯA thay panel

Từ 28/11/2026 có một process quản trị thứ hai viết bằng Rust (`rust/wms-manager`,
Dioxus Desktop native + headless CLI). Nó **dùng chung kho schema admin** với panel,
không phải một kho thứ ba:

- **Backend chọn được:** `--postgres-url` (CLI) hoặc `WMS_MANAGER_DATABASE_URL`
  (môi trường) trỏ tới PostgreSQL `admin_*` của panel; thiếu cả hai thì rơi về
  SQLite rollback (`admin.db` trong data dir của manager). UI hiển thị backend
  đang dùng cạnh số admin — operator không đoán được mình đang nói với kho nào.
- **Migrations:** manager nhúng đúng các file `db/migrations-admin` mà panel nhúng,
  cùng ledger `admin_schema_migration` — checksum `0001` phải khớp dòng panel đã
  ghi; `0002_manager_backup_history.sql` là migration đầu tiên do manager mang vào
  và **đã áp thật lên DB dev 5433** qua Manager (chạy lại trả `applied=[]`;
  `wms-manager` CLI `migrate` xác nhận already up to date).
  Không sửa migration đã chạy.
- **Tương thích auth chéo .NET ↔ Rust:** mật khẩu PBKDF2 xác thực được từ cả hai
  phía; session token 48-byte base64url cùng shape `admin_session`. Session
  verification, guard "SuperAdmin còn hoạt động cuối cùng", advisory locks đã có test.
- **Session CLI và UI nằm trong Windows Credential Manager** — target scope theo
  backend + data_dir, KHÔNG có file `session.json` plaintext. UI "Remember" ghi
  bằng `CRED_PERSIST_SESSION` (sống trong phiên Windows, không persist ra đĩa);
  lỗi DB tạm không xoá credential. Mật khẩu đăng nhập CLI đọc từ
  `WMS_MANAGER_PASSWORD` khi thiếu `--password`; `--print-token` chỉ in token cho
  headless client (bật là tắt "ghi nhớ").
- **State tiến trình đọc chéo được với panel:** `ProcessState` ghi `startedAt`
  camelCase đúng shape `WmsServerProcessManager` của panel (test round-trip cả
  hai chiều); `PgAdminStore` đóng tokio runtime trên thread riêng ngoài async
  context — CLI status/migrate thoát mã 0.
- **Đã làm thật:** start/stop server qua PID, PostgreSQL service, cấu hình,
  backup/verify/restore-clone với guard PGDATA hai chiều, audit riêng.
- **Chưa làm (placeholder trung thực trong UI):** trang Members/Roles/Sessions
  hoạt động thật; Windows Service mode; restore production/live swap.
  **wms-manager không thay thế WMS.Admin** — panel .NET vẫn là công cụ quản trị
  đầy đủ; manager là lựa chọn thứ hai (kèm đường rollback SQLite) cho cùng một
  kho admin. Chi tiết kỹ
  thuật: [`rust-desktop-server-plan.md`](./rust-desktop-server-plan.md) §Rust-4.

## Kiểm thử

```powershell
$env:CARGO_TARGET_DIR="C:/Users/NguyenHoang287/AppData/Local/Temp/opencode/wms-cargo-target"
$env:CARGO_BUILD_JOBS="2"
$env:WMS_TEST_CONNECTION="Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"

cargo test --manifest-path rust/Cargo.toml --workspace -j 2
cargo test --manifest-path rust/Cargo.toml -p wms-manager            # panel + luật quyền
cargo test --manifest-path rust/Cargo.toml -p wms-server --test users_contract
```

`wms-manager` phủ: luật phân quyền panel (`AdminAccessRules`), chính sách
binding/cookie, allow-list tham số (`WmsServerArguments`), luật
`AppAccountRules.CanWeaken` dùng chung với API, và round-trip PostgreSQL/SQLite.

> **Lịch sử:** bản này từng chạy `dotnet test tests/WMS.Admin.Tests`.
> Bộ test .NET đã bị xoá cùng mã nguồn (01/12/2026); các luật đó nay nằm trong
> `wms-core` và được test bằng `cargo test`.
