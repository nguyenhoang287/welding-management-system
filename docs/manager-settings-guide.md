# Hướng dẫn điền Settings (WMS Manager)

Trang **Settings** là nơi khai báo manager quản lý server nào, kết nối PostgreSQL nào, và
backup ghi vào đâu. Mọi trường được kiểm tra **hai lần** bằng cùng một bộ luật: một lần khi
bấm *Save configuration*, một lần nữa khi lưu vào kho cấu hình
([validate_config](../rust/wms-core/src/manager/config.rs)). Đối chiếu tên ô với
[màn Settings](../rust/wms-manager/src/ui/pages/settings_page.rs) và quyền với
[hướng dẫn quản trị](admin-panel.md).

> **Vì sao vừa cài đã thấy lỗi:** cấu hình mặc định **cố ý chưa hợp lệ**. `Server executable`
> để rỗng và `Log path` mặc định là `logs/server.log` (đường dẫn tương đối). Chỉ cần điền
> đúng hai ô này là hết lỗi:
> `The configuration is invalid — start/stop and backups are refused until it is fixed.`
> Trong lúc cấu hình chưa hợp lệ, các nút **Start / Stop / Restart / Backup** bị từ chối.

---

## 1. Điền nhanh cho máy dev (dán được ngay)

| Ô | Giá trị |
|---|---|
| Server executable | `D:\MyProject\welding-management-system\dist\rust\server\wms-server.exe` |
| API URL | `http://127.0.0.1:5233` |
| Working directory (optional) | `D:\MyProject\welding-management-system` |
| Log path | `D:\MyProject\welding-management-system\logs\server.log` |
| Health timeout (ms) | `2500` |
| Windows service name | `postgresql-x64-17` |
| Host | `127.0.0.1` |
| Port | `5433` |
| Username | `wms` |
| Database | `wms` |
| PGDATA (optional) | `D:/pgdata-wms` |
| pg_dump path | `C:\Program Files\PostgreSQL\17\bin\pg_dump.exe` |
| pg_restore path | `C:\Program Files\PostgreSQL\17\bin\pg_restore.exe` |
| psql path | `C:\Program Files\PostgreSQL\17\bin\psql.exe` |
| Backup directory | `D:\MyProject\welding-management-system\backups` |

Port PostgreSQL của máy dev là **5433**. `5432` là bản copy cũ — đừng dùng.
Đặt `WMS_MANAGER_DATABASE_URL` cho manager và `WMS_DATABASE_URL` cho server trong
môi trường khởi chạy. Các ô PostgreSQL bên dưới cấu hình công cụ backup.
Với CLI `wms-manager config`, khai rõ `--pgdata`, `--db-host`, `--db-port`,
`--db-username` và `--db-name` để chọn đúng cluster.

---

## 2. Thẻ Server

| Ô | Ví dụ | Luật (đúng như code) | Lỗi thường gặp |
|---|---|---|---|
| **Server executable** | `D:\deploy\wms-server\wms-server.exe` | Đường dẫn **tuyệt đối** kiểu Windows (`D:\...` hoặc `\\server\share\...`) và đuôi là **`exe` hoặc `dll` viết thường** | `wms-server.exe` (thiếu ổ đĩa) · `C:wms\wms-server.exe` (drive-relative) · `WMS-SERVER.EXE` (đuôi viết HOA bị từ chối) |
| **API URL** | `http://127.0.0.1:5233` | Bắt đầu bằng `http://` hoặc `https://`, không khoảng trắng, không chứa `\ @ ? #`, phần host khác rỗng và không kết thúc bằng `:` | `127.0.0.1:5233` (thiếu scheme) · `http://127.0.0.1:5233/` vẫn OK · `http://user@host` (có `@`) bị từ chối |
| **Working directory** | `D:\MyProject\welding-management-system` | Bỏ trống được; nếu điền phải là thư mục **tuyệt đối** | `.\dist` hoặc `dist\server` |
| **Log path** | `D:\logs\server.log` | Phải **tuyệt đối** (không cần đuôi cụ thể) | `logs/server.log` — chính là default, nên phải sửa |
| **Extra arguments** | `--urls http://127.0.0.1:5233` | Chỉ nhận `--urls`, `--environment`, `--contentroot`, mỗi flag phải có giá trị; giá trị `--urls` phải là http(s) | `--migrate`, `--create-admin`, `--username`, `--password`, `-u`, `-p`, `--login`… bị chặn theo tên |
| **Health timeout (ms)** | `2500` | Số nguyên từ **500** đến **30000** | `0` hoặc `60000` |

[Manager](../rust/wms-manager/src/service.rs) tìm thư mục `migrations` cạnh file exe và
truyền đường dẫn qua `WMS_MIGRATIONS_DIR` nếu có. Khi chạy bản build từ mã nguồn mà
thiếu biến này, đặt Working directory ở gốc repo để tìm được `db/migrations`.
API URL là địa chỉ manager gọi. [Server](../rust/wms-server/src/config.rs) lắng nghe theo
`WMS_BIND` (mặc định `127.0.0.1:5233`). Đổi API URL trong manager cần khớp với địa chỉ đó.

---

## 3. Thẻ PostgreSQL

| Ô | Ví dụ | Luật | Lỗi thường gặp |
|---|---|---|---|
| **Windows service name** | `postgresql-x64-17` | Không rỗng, không ký tự điều khiển | Để trống |
| **Host** | `127.0.0.1` | Không rỗng, không khoảng trắng, không chứa `/ \ @ ' "` | `localhost:5433` (dính port vào host) |
| **Port** | `5433` | Khác 0, là số cổng hợp lệ | `0` hoặc để trống |
| **Username** | `wms` | Không rỗng, không ký tự điều khiển | — |
| **Database** | `wms` | Chỉ chữ/số ASCII và dấu `_` | `wms-prod` (gạch nối), `wms db` (khoảng trắng) |
| **PGDATA (optional)** | `D:/pgdata-wms` | Bỏ trống được; nếu điền phải tuyệt đối. Dùng để chặn backup ghi vào trong data directory | `pgdata-wms` |
| **pg_dump / pg_restore / psql path** | `C:\Program Files\PostgreSQL\17\bin\pg_dump.exe` | Cả ba đều phải **tuyệt đối** | `pg_dump.exe` |

Connection này được truyền **tường minh** (`--host --port --username`) cho `pg_dump`,
`pg_restore`, `psql`. Nếu để trống, libpq sẽ tự kết nối `localhost:5432` bằng tài khoản
Windows hiện tại — tức là vào nhầm cluster cũ.

---

## 4. Thẻ Backup

Từ bản có backup WPS, hãy đặt biến môi trường **WMS_FILE_ROOT** của tiến trình
Manager thành đường dẫn tuyệt đối tới đúng kho tệp của máy chủ được sao lưu. Nếu
PostgreSQL tham chiếu tệp WPS mà kho chưa cấu hình, thiếu tệp, sai kích thước hoặc
sai SHA-256, Manager từ chối tạo backup. Manager không sửa kho nguồn.

Giữ nguyên cả thư mục **.wms-backup**, không chỉ tệp **.dump**. Gói gồm PostgreSQL
dump, **manifest.json** và nội dung WPS theo cùng snapshot. Verify kiểm tra cả
dump lẫn từng tệp; backup **.dump** cũ chỉ xác minh được dữ liệu PostgreSQL.
Verify/Restore trong Manager vẫn cần bản ghi lịch sử của gói. Khi mất kho
quản trị, giữ nguyên manifest ngoài DB để đối chiếu dump và tệp khi phục hồi riêng.

Restore vẫn chỉ tạo database mới tên **wms_restore_***. Gói mới còn đặt tệp vào
thư mục **<database>.files** mới cạnh gói backup. Dùng đường dẫn Manager báo làm
WMS_FILE_ROOT của **server thử nghiệm** kết nối clone. Không trỏ server thử vào
kho nguồn. Backup legacy không tự khôi phục tệp WPS.

| Ô | Ví dụ | Luật | Lỗi thường gặp |
|---|---|---|---|
| **Backup directory** | `D:\backups\wms` | Đường dẫn **tuyệt đối** và **không được nằm trong PGDATA** (cả hai chiều: backup ⊄ PGDATA và PGDATA ⊄ backup) | `D:\pgdata-wms\dump` · `D:\` khi PGDATA là `D:\pgdata-wms` |
| **Allow production backups** | bật khi thật sự cần | Chỉ là *cho phép*; mỗi lần backup production vẫn phải xác nhận riêng | Bật nhưng không xác nhận khi chạy |

Nếu PGDATA để trống thì guard chặn "backup nằm trong PGDATA" không thể chạy. Điền PGDATA để
việc chặn này có tác dụng, đừng coi việc bỏ trống là "đã an toàn".

---

## 5. Thẻ Security

Panel bind address và Panel port là trường cấu hình tương thích với panel cũ.
Mở manager bằng `wms-manager.exe ui`. Giá trị 5240 không phải địa chỉ API của WMS.

| Ô | Ví dụ | Luật |
|---|---|---|
| **Session days** | `1` | 1–90 (dùng khi *không* bật "Remember") |
| **Remember-me days** | `30` | 1–90 (dùng khi bật "Remember") |
| **Panel bind address** | `127.0.0.1` | Phải là địa chỉ **IPv4**, ví dụ `0.0.0.0` hay `127.0.0.1` |
| **Panel port** | `5240` | Khác 0 |

---

## 6. Tra lỗi theo thông báo

| Thông báo | Nguyên nhân | Cách sửa |
|---|---|---|
| `server executable must be a Windows absolute .exe or .dll path` | Thiếu ổ đĩa, thiếu root, hoặc đuôi không phải `exe`/`dll` chữ thường | Dùng dạng `D:\...\wms-server.exe` |
| `server working directory must be a Windows absolute directory` | Ô Working directory đang tương đối | Sửa thành `D:\...` hoặc để trống |
| `server log path must be a Windows absolute path` | Log path còn là `logs/server.log` | `D:\logs\server.log` |
| `server API URL must be an absolute http(s) URL` | Thiếu `http://`, có khoảng trắng, có `@`, `?`, `#` hoặc host rỗng | `http://127.0.0.1:5233` |
| `server health timeout must be between 500 and 30000 ms` | Ngoài khoảng | Ví dụ `2500` |
| `server extra arguments: ...` | Có flag bị chặn hoặc flag lạ / thiếu giá trị | Chỉ dùng `--urls`, `--environment`, `--contentroot` |
| `PostgreSQL host must be a host name or IPv4 address` | Host rỗng / có khoảng trắng / có `/ \ @ ' "` | `127.0.0.1` |
| `PostgreSQL port must not be zero` | Port = 0 | `5433` |
| `PostgreSQL database name may contain only ASCII letters, digits and underscore` | Tên DB có `-`, dấu cách, tiếng Việt | `wms` |
| `pg_dump_path must be a Windows absolute path` | Đường dẫn tool tương đối | Đường dẫn đầy đủ tới `...\PostgreSQL\17\bin\pg_dump.exe` |
| `backup directory must not contain the PostgreSQL data directory` | Backup trùng/nằm trong PGDATA | Chọn thư mục ngoài PGDATA |
| `session lifetime must be between 1 and 90 days` | Session hoặc Remember ngoài 1–90 | `1` và `30` |
| `admin bind address must be an IPv4 address` | Ghi `localhost` thay vì IP | `127.0.0.1` |
| `admin port must not be zero` | Port = 0 | `5240` |

---

## 7. Lưu ở đâu, quyền nào cần

- Cấu hình nằm trong bảng `admin_state` của kho PostgreSQL (`--postgres-url` /
  `WMS_MANAGER_DATABASE_URL`).
- Xem cấu hình chỉ cần đăng nhập; **lưu** cần quyền `settings.update`
  (thiếu quyền thì trang hiện *"Saving needs the settings.update permission."*).
- Mọi thay đổi đều ghi audit `settings.update`.

## 8. Sau khi lưu

1. Cấu hình hợp lệ ⇒ banner đỏ biến mất, Start/Stop/Restart và Backup hoạt động lại.
2. Bấm **Start** để chạy server, rồi kiểm tra `http://127.0.0.1:5233/readyz` trả
   `{"status":"ready"}`.
3. Backup đầu tiên nên chạy vào thư mục backup đã cấu hình rồi dùng **Verify** để đối chiếu
   SHA-256 với bản ghi trong history.
