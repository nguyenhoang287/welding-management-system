> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Đồng bộ desktop ↔ server — WMS

**Ngày:** 27/10/2026 · **Trạng thái:** ĐÃ TRIỂN KHAI (Wave 2S)
**Trả lời:** `implementation-plan.md` §9 câu 19 · thay thế dòng "KHÔNG làm" ở
[`desktop-plan.md`](./desktop-plan.md) §5

## 1. Bài toán, và bài toán KHÔNG phải

Máy trạm văn phòng mất mạng tới server LAN/VPN vài phút — hoặc vài giờ khi VPN
rớt. Trước wave này, mỗi thao tác ghi trong khoảng đó **mất trắng**: form báo
"the server could not be reached", người dùng phải nhớ và nhập lại. Và màn đang
xem thì trắng, dù dữ liệu vừa đọc cách đó một phút.

Wave này giải đúng hai việc đó:

1. **Thao tác ghi không mất.** Không tới được server ⇒ ghi vào hàng chờ trên
   đĩa, tự gửi lại theo thứ tự khi có mạng.
2. **Màn đã xem vẫn đọc được.** Không tới được server ⇒ hiển thị bản chụp cuối
   kèm nhãn "dữ liệu lưu lúc HH:mm".

Wave này **KHÔNG** làm — và những dòng dưới đây là quyết định, không phải việc
còn thiếu:

| Không làm | Vì sao |
|---|---|
| Mirror cơ sở dữ liệu về từng máy, đọc/ghi hoàn toàn offline | Đảo quyết định "một PostgreSQL trung tâm" (`desktop-plan.md` §2). Cần change sequence + tombstone + engine đồng bộ hai chiều; phạm vi lớn hơn nhiều lần giá trị nó mang lại cho một máy trạm văn phòng |
| Tự động làm mới màn hình khi người khác sửa | Một trang tự tải lại trong lúc ai đó đang gõ form là lấy form khỏi tay họ. Feed chỉ báo "có thay đổi", người dùng bấm Reload |
| Sửa được bản ghi **tạo ra lúc offline** | Bản ghi đó chưa có id của server. UI tự nhiên chặn: nó không có trong danh sách để mở |
| Nhập Excel / xuất file khi offline | Cả hai đều chờ kết quả server-side mà người dùng đang nhìn |
| Hàng chờ trên trình duyệt (IndexedDB) | `ISyncStore` đã tách sẵn; web đăng ký `NullSyncStore` và giữ nguyên hành vi cũ. Mở lại ở W3-02 |

## 2. Kiến trúc

```
                      ┌──────────────────────────────────────────┐
  Blazor pages ──────▶│ SyncService   (WMS.Web.UI/Services/Sync) │
  (22 call site ghi)  │  • online → ApiClient → server           │
                      │  • offline → ISyncStore.outbox           │
                      └───────────────┬──────────────────────────┘
                                      │
   ApiClient (đọc) ───────────────────┤
     • 2xx → cache                    │  ISyncStore
     • lỗi mạng → đọc cache           │   ├─ Desktop: SqliteLocalStore
     • 4xx/5xx → ném lỗi (KHÔNG cache)│   └─ Web:     NullSyncStore
                                      │
   ChangeFeedClient ──────────────────┘  (GET /api/v1/changes)
   ConnectivityMonitor  (GET /readyz 30 s)
                    │
                    ▼
              SyncState ──▶ banner trong MainLayout + badge "Waiting" ở sidebar
```

**Vì sao tách hai đường (đọc / ghi):** một lần đọc hỏng có thể phục vụ bản cũ
mà không ai mất gì; một lần ghi hỏng thì phải nói rõ "đã lưu ở máy này" hay
"chưa lưu". Gộp chúng vào một lớp là gộp hai lời hứa khác nhau.

**Vì sao lõi nằm trong `WMS.Web.UI`:** cả hai host dùng chung. Chỉ `ISyncStore`
là khác — đúng một điểm khác biệt, như `IPlatform` đã làm với phiên đăng nhập.

## 3. Hàng chờ (outbox)

### Dữ liệu một entry

| Trường | Ý nghĩa |
|---|---|
| `client_operation_id` | Khoá của entry trên máy này |
| `user_id` + `server_url` | Hàng chờ thuộc về MỘT người và MỘT server |
| `method` / `path` / `body_json` | Đúng yêu cầu đã soạn lúc bấm Save — không dựng lại sau |
| `idempotency_key` | Một UUID cho entry, dùng lại ở MỌI lần thử |
| `resource_key` | "tasks:17", "P1/drawings:new" — để giữ thứ tự trên cùng một dòng |
| `state` | `Pending` / `Conflict` / `Failed` |
| `attempts`, `next_attempt_at` | Lịch thử lại |
| `conflict_json` | Nguyên văn `409 conflict` của server, để trang Waiting hiện ai đã sửa; **không** dùng cho `idempotency_key_reuse` |

### Luật gửi lại (`WMS.Domain.Sync.SyncRules` — hàm thuần, đã test)

| Tình huống | Xử lý |
|---|---|
| 2xx | Xoá entry, xoá cache liên quan |
| Mạng / timeout / 408 / 425 / 429 / 5xx | Giữ `Pending`, backoff 1 s → 5 s → 15 s → 60 s → 5 phút; dừng cả lượt gửi |
| `409 conflict` | `Conflict`, lưu body, **chặn mọi entry sau trên cùng `resource_key`** |
| `409 idempotency_key_reuse` | Không mở “Keep mine”, không ghi `conflict_json`, không tự đổi key. Desktop .NET giữ `Pending` + backoff ngắn vì request đầu có thể còn đang chạy (quá 50 lần thì `Failed`); Rust đánh dấu `Failed` ngay. Cả hai chặn entry sau trên cùng `resource_key` để reconcile |
| 404 trên DELETE | Coi là xong (dòng đã biến mất) |
| 400 / 403 / 405 / 413 / 415 / 422 | `Failed` — thử lại y nguyên sẽ hỏng y nguyên |
| Quá 50 lần | `Failed` — chuyển cho người xem |

**Vì sao một entry hỏng chặn các entry sau trên cùng dòng:** chúng được nhập
trên một trạng thái chưa từng tồn tại trên server. Gửi tiếp là áp một chuỗi thay
đổi lên một dòng khác với cái người dùng đã nhìn.

**Vì sao idempotency giờ phủ cả PATCH/PUT/DELETE** (trước chỉ POST): một retry
sau khi mất response mang version đã cũ, server trả 409 — và client không phân
biệt được với xung đột thật. Mọi client sẽ thấy "người khác vừa sửa" cho chính
thao tác của mình.

## 4. Bản chụp đọc (cache)

- Lưu **nguyên văn body JSON** của response 2xx, khoá là path + query đã sắp xếp
  (`CacheKeys.For`).
- **Không** lưu: `/api/v1/auth/*`, `/readyz`, `/healthz`, `*:export`, payload >
  2 MB.
- Giới hạn: 300 entry hoặc 40 MB, xoá cũ nhất trước.
- **Chỉ fallback khi lỗi ĐƯỜNG TRUYỀN.** 403/404/500 là server đang trả lời —
  phục vụ bản cũ thay cho lời từ chối sẽ giấu một quyền vừa bị thu hồi.
- **Read tổng hợp phải bị xoá rộng hơn read thường.** Dashboard dự án
  (`/projects/{code}/dashboard`) đọc từ nhiều nguồn, nên mọi write project-scoped
  xoá dashboard của dự án đó; write `joint_stage_event` xoá cùng; write
  `certificate`/`task` (nguồn alert toàn công ty) xoá `/api/v1/projects` — không
  có prefix hẹp hơn phủ được mọi dashboard khi write không mang `projectCode`.
- Xoá toàn bộ khi đăng xuất.

## 5. Change feed

`GET /api/v1/changes?since=&limit=` (cấp công ty) và
`GET /api/v1/projects/{code}/changes?since=&limit=` (cấp dự án).

- Trả **entity + id + projectCode + updatedAt + deleted** — **không** trả dữ
  liệu. Client nghe thấy "có đổi" thì xoá cache; màn hình đọc lại bằng endpoint
  thường. Nhờ vậy chỉ có MỘT hình dạng dữ liệu trên dây, và MỘT nơi quyết định
  người này được thấy gì.
- Hàng xoá mềm **có** xuất hiện (`deleted: true`). Đây là lý do client biết được
  một dòng đã biến mất mà không cần bảng tombstone.
- Quyền: feed dự án phải xác định dự án theo `code + org_id + deleted_at` trước.
  Cross-org/thiếu/đã xoá ⇒ **404**; cùng org nhưng không phải thành viên ⇒
  **403**. Sau đó lọc theo `drawing.view` / `material.view` / `weldmap.view` /
  `production.view` / `quality.view`. Entity người dùng không được xem thì **bỏ
  qua**, không 403 cả request — người chỉ có quyền bản vẽ vẫn cần biết bản vẽ đổi.
  SQL phải giữ `p.org_id = caller.OrgId`: `project.code` duy nhất toàn hệ thống,
  thiếu predicate này sẽ trả đúng dự án của tổ chức khác.
- Client lùi mốc 2 phút mỗi lần lưu cursor (`SyncOptions.ChangeCursorOverlap`):
  `updated_at` là `now()` lúc **bắt đầu** transaction, nên hai transaction chồng
  nhau có thể commit lệch thứ tự. Lặp một entry tốn một lần xoá cache; bỏ sót
  một entry tốn một màn hình cũ.
- **Cursor phải đọc chéo được giữa .NET và Rust (28/11/2026):** cursor là keyset
  `v1|ticks|tableOrder|id` mã hoá base64url (`ticks` = .NET `DateTime.Ticks`, 100 ns
  từ 0001-01-01 UTC — không phải Unix epoch). Trong giai đoạn strangler, desktop
  Rust (`wms-sync`) và desktop .NET cùng dùng một SQLite cursor store, và hai server
  có thể thay nhau trả lời — cursor do .NET phát mà Rust không hiểu là client lùi
  về đầu backlog hoặc bỏ sót. Server Rust đã parity format này; luật client không đổi.
  Chi tiết contract: [`api-contract.md`](./api-contract.md) §5.4 (quy tắc 11).

Migration `0007_sync_change_feed.sql` chỉ thêm **index** trên
`updated_at`/`created_at` (không bảng, không cột). Trước đó mỗi lần poll là một
lần quét toàn bảng cho mỗi bảng được hỏi.

## 6. Giới hạn đã biết

| Giới hạn | Ghi chú |
|---|---|
| Tạo offline rồi sửa tiếp bản ghi đó | Không. Chưa có id server ⇒ chưa có dòng để mở |
| Hàng chờ > 24 h | Record idempotency hết hạn; PATCH replay có thể nhận 409. Entry hiện "cần xem lại", không tự thử mãi |
| Cache là plaintext trên đĩa | Xoá khi đăng xuất. Mã hoá (SQLCipher) để sau — đánh đổi đã ghi, giống cách token DPAPI đã ghi |
| Hai instance desktop cùng chạy | Server idempotency chống nhân đôi, nhưng hai cửa sổ cùng một file SQLite là chưa được hỗ trợ |
| Change feed không phải replication | Chỉ để làm mới cache. Không dùng nó để dựng lại dữ liệu |

## 7. Kiểm chứng

- `tests/WMS.Domain.Tests/Sync/SyncRulesTests.cs` — luật backoff/phân loại.
- `tests/WMS.Web.UI.Tests/` — 43 test: enqueue, FIFO, dedupe theo key, conflict
  chặn dòng, overwrite, terminal, backoff, DELETE 404, cách ly user/server,
  fallback cache, không cache lỗi, key/prefix, change feed.
- `tests/WMS.Server.Tests/Api/ChangesEndpointTests.cs` — feed qua HTTP thật.
- `tests/WMS.Server.Tests/Features/IdempotencyMiddlewareTests.cs` — PATCH/PUT/
  DELETE replay, cùng key khác path ⇒ 409.

### Kiểm tay (8 kịch bản)

1. Online bình thường: sửa task ⇒ Applied, không có entry trong hàng chờ.
2. Tắt WMS.Server: sửa task ⇒ banner "No server connection", sidebar có badge.
3. Màn đã xem trước đó vẫn hiển thị, kèm "Showing data saved at HH:mm".
4. Đóng app khi đang offline, mở lại ⇒ hàng chờ còn nguyên (SQLite).
5. Bật server ⇒ hàng chờ tự rỗng trong ≤ 30 s; kiểm tra bảng đích chỉ có MỘT dòng.
6. Hai client sửa cùng một dòng ⇒ client sau nhận Conflict; trang Waiting hiện
   tên người sửa trước; "Keep mine" gửi lại với version mới.
7. Đăng xuất khi còn hàng chờ ⇒ hàng chờ và cache bị xoá.
8. Web (WASM): mất mạng ⇒ vẫn báo "server could not be reached", KHÔNG hứa đã lưu.

## 8. File chính

```
src/WMS.Domain/Sync/SyncRules.cs                 luật thuần
src/WMS.Web.UI/Services/Sync/
  ISyncStore.cs · SyncModels.cs · SyncOptions.cs
  CacheKeys.cs · ResourceKeys.cs
  SyncService.cs · ChangeFeedClient.cs · ConnectivityMonitor.cs
src/WMS.Web.UI/Services/SyncState.cs             trạng thái cho banner
src/WMS.Web.UI/Services/ApiClient.cs             fallback cache + SendStoredAsync
src/WMS.Web.UI/Services/ApiJson.cs               một bộ serializer cho cả replay
src/WMS.Web.UI/Pages/PendingWrites.razor         trang /pending
src/WMS.Desktop/Services/SqliteLocalStore.cs     cache + outbox trên đĩa
src/WMS.Server/Auth/IdempotencyPurgeService.cs   dọn record hết hạn mỗi giờ
src/WMS.Server/Features/Changes/ChangesService.cs
src/WMS.Server/Endpoints/ChangesEndpoints.cs
db/migrations/0007_sync_change_feed.sql          chỉ index
```
