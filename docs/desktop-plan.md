> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# Kế hoạch app desktop Windows — WMS

**Ngày:** 24/10/2026 · **Cập nhật:** 25/11/2026 · **Trạng thái:** ĐÃ TRIỂN KHAI (Wave 2D đóng)
**Thuộc:** Wave 2D — bảng việc & cổng ở [`implementation-plan.md`](./implementation-plan.md) §4b

> **Cập nhật 25/11/2026 — tài liệu này là LỊCH SỬ TRIỂN KHAI, không phải hướng đi hiện tại.**
> Host trình duyệt `WMS.Web` đã bị **archive** vào `legacy/web/` (quyết định 24/11/2026: bỏ
> web app). `WMS.Web.UI` vẫn là thư viện UI của desktop .NET đang chạy, và `WMS.Desktop` vẫn
> là client hoạt động. Hướng phát triển kế tiếp là **Rust + Dioxus Desktop** — xem
> [`rust-desktop-server-plan.md`](./rust-desktop-server-plan.md). Đọc các mục dưới đây như bối
> cảnh đã xảy ra; đừng dựng lại `WMS.Web` từ chúng.

**Quyết định nền:** "Desktop trước, Android để sau" (24/10/2026 — plan §9 câu 1). Tài liệu
này cụ thể hoá chữ **"desktop"**: một **chương trình Windows thật** — exe, icon, cửa sổ
riêng — chạy trên máy trạm văn phòng, nói chuyện với **cùng server, cùng PostgreSQL, cùng
hợp đồng API** như client web. Không phải một hệ thống thứ hai, và không đụng một dòng luật
hay một bảng DB nào.

## 1. Mục tiêu

1. Người văn phòng QC mở **một chương trình** (double-click, icon trên desktop) thay vì mở
   trình duyệt rồi gõ địa chỉ — giữ thói quen với app cũ.
2. **Không viết lại UI**: 10 màn của Wave 1 (W1-12) và mọi màn tương lai nằm trong **một
   thư viện UI duy nhất** dùng chung cho trình duyệt và desktop — sửa một chỗ, chạy cả hai
   nơi.
3. Phần "chỉ desktop làm được tốt": hộp thoại mở/lưu file Windows, token bảo vệ bằng DPAPI,
   ghi nhớ trạng thái cửa sổ, đóng app mở lại còn phiên.

## 2. Kiến trúc: một thư viện UI, hai host

```
   WMS.Web  (host trình duyệt — Blazor WASM, PWA)   ─┐
                                                     ├─▶  WMS.Web.UI (RCL mới)
   WMS.Desktop (host Windows — WPF + BlazorWebView) ─┘    10 màn · layout · ApiClient · AuthState
```

- **`WMS.Web.UI`** (Razor Class Library): toàn bộ `Pages/`, `Layout/`, `Services/`
  (`ApiClient`, `AuthState`, storage qua `IPlatform` — W2D-03), `_Imports.razor`,
  `App.razor` (Router). Mọi **màn mới của Wave 2 cũng nằm ở đây** — không phân biệt host.
- **`WMS.Web`** (giữ tên, thu về vai trò WASM host): `Program.cs` đăng ký service +
  `RootComponents.Add<Web.UI.App>("#app")`; `wwwroot/` nguyên vẹn (index.html, manifest,
  service-worker, appsettings, auth-storage.js, css). PWA như cũ.
- **`WMS.Desktop`** (mới: WPF + `Microsoft.AspNetCore.Components.WebView.WPF`): cửa sổ
  chính chứa `BlazorWebView`, HostPage là một `index.html` tối giản (chỉ css + scoped css,
  **không** service worker / manifest), root component là cùng `Web.UI.App`. DI đăng ký
  **giống hệt** WASM: `HttpClient` (BaseAddress từ cấu hình cạnh exe) → `AuthState` →
  `ApiClient`.

`HttpClient` của desktop gọi API trực tiếp, không qua same-origin của trình duyệt, nên
**không dính CORS** — phần mà server mở cho WASM chạy dev, desktop không cần và không thấy.

**Vì sao Blazor Hybrid (WPF) chứ không phải phương án khác:**

| Phương án | Vì sao loại |
|---|---|
| WPF/WinUI thuần (XAML) | Hai bộ UI song song mãi mãi; 10 màn đã có phải viết lại; mọi màn Wave 2 làm hai lần |
| Electron / Photino | Rời chuỗi công cụ .NET; không tái dùng được Blazor theo cách được hỗ trợ |
| Cài PWA từ trình duyệt (không code) | Giữ làm **phương án dự phòng không tốn công** (manifest + service worker có sẵn từ W0-04), nhưng không phải chương trình thật: không có hộp thoại file chuẩn, token nằm trong localStorage |
| Desktop offline-first (nhúng DB mỗi máy) | Đổi kiến trúc "một PostgreSQL trung tâm" thành engine đồng bộ đa máy — phạm vi lớn, mâu thuẫn với hướng đã chọn và với cutover W4. Nếu sau này cần: hàng chờ ghi W3-02 (`WriteQueue`) đặt trong RCL thì **cả hai host** dùng được |

## 3. Việc & kiểm chứng — chi tiết kỹ thuật

Bảng việc (mã, file, "xong khi") nằm ở `implementation-plan.md` §4b; đây là phần kỹ thuật.

### W2D-01 — Tách RCL `WMS.Web.UI` — ✅

**Đi sang RCL:** `Pages/` (11 cặp `.razor` + `.razor.css`), `Layout/`, `Services/ApiClient.cs`,
`Services/AuthState.cs`, `_Imports.razor`, `App.razor`.
**Ở lại `WMS.Web`:** `Program.cs`, `wwwroot/` nguyên vẹn, `Properties/`, csproj.

- `App.razor` (Router) nằm trong RCL; host WASM đổi đúng một dòng đăng ký root component
  sang `WMS.Web.UI.App`.
- `.razor.css` (CSS isolation) đi theo page của nó — RCL hỗ trợ chuẩn; host load bundle
  `WMS.Web.styles.css` như cũ, RCL phát riêng `WMS.Web.UI.styles.css`.
- `auth-storage.js` **ở lại wwwroot của WASM host**: chỉ `BrowserPlatform` (W2D-03) dùng
  nó, import theo đường dẫn tương đối của host.
- **Gate bắt buộc, chạy trước khi đụng desktop (LỊCH SỬ — cả hai script đã xoá cùng
  `WMS.Web` ngày 25/11/2026):** `scripts/verify-web.py` (10 màn, trình
  duyệt thật, kiểm tràn ngang 360px) + `scripts/verify-signin.py` phải xanh y như trước khi
  tách. Việc tách mà chỉ "build xanh" không chứng minh gì — Blazor render ở client
  (bài học đã ghi ở plan §3, sau W1-12).

### W2D-02 — Host `WMS.Desktop` (WPF + BlazorWebView) — ✅

- `MainWindow.xaml`: `BlazorWebView HostPage="wwwroot/index.html"`, RootComponents gán
  `#app` → `WMS.Web.UI.App` và `head::after` → `HeadOutlet`.
- `index.html` của desktop: tối giản — `css/tokens.css`, `css/app.css`,
  `WMS.Web.UI.styles.css`, spinner. Không service worker, không manifest, không
  `blazor.webassembly.js`.
- DI trong `App.xaml.cs`: `HttpClient` (BaseAddress từ W2D-04) + `IPlatform` →
  `WindowsPlatform` + `AuthState` + `ApiClient` — cùng danh sách với WASM, chỉ khác
  `IPlatform`.
- Ghi nhớ kích thước/vị trí cửa sổ vào `%LOCALAPPDATA%\WMS\window.json`.

**Xong khi:** exe chạy trên máy này, đăng nhập admin thật vào server + PostgreSQL cục bộ
(5433), vào đủ 10 màn, console không exception.

### W2D-03 — `IPlatform`: thu phần chạm trình duyệt về một interface — ✅

Điều tra ngày 24/10 (grep `IJSRuntime|localStorage` trên `src/WMS.Web`): đúng **một** điểm
chạm — `Services/BrowserStorage.cs` (+ `auth-storage.js`). Bề mặt nhỏ là may mắn, và là
cái gate sẽ dựa vào.

```
WMS.Web.UI/Services/IPlatform.cs        GetAsync/SetAsync/RemoveAsync (phiên)
                                        + PickSaveFileAsync(tên mặc định) / PickOpenFileAsync()
WMS.Web/Services/BrowserPlatform.cs     localStorage qua JS — như cũ
WMS.Desktop/Platform/WindowsPlatform.cs DPAPI + SaveFileDialog/OpenFileDialog
```

- `AuthState` đổi phụ thuộc từ `BrowserStorage` sang `IPlatform`; WASM đăng ký
  `BrowserPlatform`, desktop đăng ký `WindowsPlatform`.
- Token desktop: `ProtectedData` (CurrentUser — package
  `System.Security.Cryptography.ProtectedData`) ghi `%LOCALAPPDATA%\WMS\session.dat`.
  Không user khác đọc được và không JS nào đọc được — hơn localStorage một bậc, dù vẫn là
  dữ liệu trên đĩa (đánh đổi ghi rõ, xoá khi đăng xuất).
- **Xong khi:** WASM — phiên sống qua lần mở lại app như cũ; desktop — đóng app mở lại còn
  phiên; `grep IJSRuntime src/WMS.Web.UI` ngoài `BrowserPlatform` ⇒ 0 kết quả.

### W2D-04 — Cấu hình server + trạng thái kết nối — ✅

- `appsettings.json` **cạnh exe** (`Server:BaseUrl`) + một màn Settings trong app: nhập
  URL, bấm "Kiểm tra" ⇒ gọi `/readyz` ⇒ hiện trạng thái server; lưu về file.
- Thanh trạng thái cuối cửa sổ: ● đã kết nối / ○ mất kết nối — lật trạng thái khi một
  request thất bại, thử lại thầm lặng. **Mất server là thông báo rõ "không tới được server
  tại \<url\>"** — không crash, không treo form đang mở.
- Lưu ý khác biệt: WASM đọc settings bằng cách fetch qua HTTP vì trình duyệt không có đĩa
  (comment đầy đủ trong `Program.cs` của WASM); desktop đọc file trực tiếp — code khác
  hẳn nhau, chỉ chung `BaseUrl` cuối cùng mà `ApiClient` tiêu thụ.

### W2D-05 — Excel qua hộp thoại Windows — ✅

Server đã có `GET /api/v1/welders:export` + import (W1-10: ClosedXML, 6 test round-trip).
Desktop chỉ thêm **lớp dialog**: nút "Xuất file" ⇒ `SaveFileDialog` (tên mặc định
`welders-2026-10-24.xlsx`) ⇒ stream từ API ghi thẳng vào đích; "Nhập file" ⇒
`OpenFileDialog` ⇒ POST. Trình duyệt làm việc này bằng thẻ tải về; desktop làm bằng dialog
chuẩn Windows. Format của file do 6 test round-trip của W1-10 bảo đảm — wave này không
đụng lại.

### W2D-06 — Đóng gói & phát hành — ✅

```
dotnet publish src/WMS.Desktop -c Release -r win-x64 --self-contained \
  /p:PublishSingleFile=true -o dist/desktop
```

- `scripts/build-desktop.ps1`: lệnh trên + zip thành `dist/wms-desktop-<phiên bản>.zip`.
- Máy đích: Windows 10 1809+; **WebView2 Evergreen** (Windows 11 có sẵn; Windows 10 có thể
  thiếu). App kiểm tra lúc khởi động — thiếu thì chỉ đường cài bootstrapper chính thức của
  Microsoft trong thông báo, không crash trắng.
- **Kiểm chứng:** giải nén bản publish vào một thư mục sạch trên máy này rồi chạy từ đó —
  không cần .NET SDK, không cần source.
- Tự cập nhật (Velopack): **mở rộng, để sau** — ghi ở §5.

### W2D-07 — CI job build desktop — ✅

Job publish win-x64 + upload artifact vào `ci.yml`. Đã mở: job `desktop` chạy trên
`windows-latest` mỗi push main (PR bỏ qua — 160 MB self-contained không cần cho review),
publish single-file, kiểm 8 file web assets phải đi cùng exe, upload artifact
`wms-desktop-win-x64` giữ 14 ngày. Trước đây bị chặn cùng W0-09 vì `workflow scope` —
đã refresh 24/10/2026.

## 4. Cổng Wave 2D (bàn giao được khi)

1. Người văn phòng cài từ zip trên máy Windows thường (không .NET SDK): đăng nhập thật,
   thao tác đủ 10 màn với server + PostgreSQL thật, xuất được file Excel.
2. **Trình duyệt không hồi quy:** cùng một RCL — `verify-web.py` + `verify-signin.py` xanh.
3. Một ngày làm việc không cần mở trình duyệt; đóng app mở lại còn phiên; mất mạng server
   ⇒ thông báo rõ, không mất form đang mở.

## 5. KHÔNG làm trong wave này

- ~~**Offline-first / đồng bộ**~~ — **ĐÃ LÀM Ở WAVE 2S (27/10/2026)**, xem
  [`desktop-sync-plan.md`](./desktop-sync-plan.md). Phạm vi đã chọn KHÔNG phải offline-first:
  desktop vẫn cần mạng để làm việc bình thường, nhưng thao tác ghi khi mất mạng được xếp
  hàng trên đĩa và màn đã xem đọc bản chụp cuối. Quyết định "một PostgreSQL trung tâm" ở §2
  giữ nguyên.
- **Android** — Wave 3 giữ nguyên, mở lại sau khi desktop bàn giao.
- **OIDC/SSO cho desktop** — mật khẩu nội bộ như W1-05; OIDC (W4-07) là việc của server,
  khi có thì mọi client hưởng.
- **Auto-update installer** (Velopack) — mở rộng khi số máy nhiều; bản đầu phát zip.
- **Multi-window, in ấn** — in giữ ở W3-06; Ctrl+P trong WebView2 vẫn dùng được tự nhiên.

## 6. Rủi ro & đối sách

| Rủi ro | Đối sách |
|---|---|
| Tách RCL làm gãy WASM | Gate W2D-01 là verify-web + verify-signin chạy lại **ngay sau khi tách, trước khi đụng desktop** |
| Component gọi JS interop ngoài `IPlatform` | Gate grep `IJSRuntime` (hiện 1 file); mọi JS interop mới bắt buộc qua `IPlatform` |
| WebView2 thiếu trên máy xưởng | Kiểm tra lúc khởi động + chỉ đường bootstrapper; ghi trong hướng dẫn cài |
| Khởi động lạnh WebView2 ~1 giây | Cửa sổ WPF hiện ngay với splash tĩnh; WebView render phía sau |
| Token nằm file dù có DPAPI | Đánh đổi ghi rõ ở W2D-03: scope CurrentUser, xoá khi đăng xuất — hơn localStorage vì JS không đọc được |
| Hai host lệch cấu hình | Mỗi host có đúng một chỗ đọc BaseUrl; màn Settings chỉ tồn tại ở desktop |

## 7. Câu hỏi mở liên quan

- ~~Desktop có **bắt buộc** chạy khi mất mạng tới server không (hàng chờ ghi offline)?~~
  **Đã trả lời 27/10/2026 — Wave 2S.** Mặc định vẫn cần mạng; khi mất mạng, thao tác ghi vào
  hàng chờ trên đĩa và tự gửi lại, màn đã xem đọc bản chụp cuối. Lõi đặt trong RCL
  (`WMS.Web.UI/Services/Sync/`) đúng như dòng này dự kiến, nên web dùng lại được (W3-02).
  Chi tiết: [`desktop-sync-plan.md`](./desktop-sync-plan.md).
