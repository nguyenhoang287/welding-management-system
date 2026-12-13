# Quy tắc UI/UX cho màn mới (WMS desktop)

Tài liệu này là bộ luật ngắn để màn mới **ăn nhập** với app đang có, rút ra từ chính
hệ thống hiện tại và từ đợt soi 12 màn ngày 07/12/2026. Khi làm một tính năng giao diện,
đọc hết một lượt rồi làm; checklist ở §9 là cổng cuối.

## 0. Hệ thống đang có gì

| Thứ | Ở đâu |
| --- | --- |
| Token (màu, chữ, bo góc, khoảng cách, z-index) | `rust/wms-ui/assets/tokens.css` |
| Component dùng chung | [wms-ui](../rust/wms-ui/src/) và [ui.rs](../rust/wms-desktop/src/ui.rs) cho các tên dùng trong màn hình |
| Control và bố cục | [controls.rs](../rust/wms-desktop/src/ui/controls.rs) cho Select và FileZone, [date_field.rs](../rust/wms-desktop/src/ui/date_field.rs) cho DateField, [shell.rs](../rust/wms-desktop/src/ui/shell.rs) cho Shell, Pill và SyncBanner |
| Đăng nhập và điều hướng | [app.rs](../rust/wms-desktop/src/app.rs), [auth.rs](../rust/wms-desktop/src/app/auth.rs), [routing.rs](../rust/wms-desktop/src/app/routing.rs) |
| Lớp paint của desktop | `rust/wms-desktop/assets/app.css` |
| Lưới Excel-style | [grid.rs](../rust/wms-desktop/src/grid.rs) khai báo module. Chọn phần cần sửa theo §4 |

Phong cách chốt của app: **flat** — nền xám nhạt, card trắng viền hairline 1px, bo 8/12px,
**chỉ lớp nổi (dialog, popover, toast) mới có bóng**, font hệ thống, **không có dark mode**.
Không Tailwind, không thư viện component ngoài: mọi thứ là Dioxus + CSS thuần.

Copy trên giao diện là **tiếng Anh**; tài liệu và comment giải thích là tiếng Việt/Anh theo
quy ước của repo.

## 1. Control: dùng cái của app, không dùng cái của trình duyệt

| Cần | Dùng | Không dùng |
| --- | --- | --- |
| Ô nhập chữ | `class: "inp"` | `<input>` trần |
| Dropdown | `crate::ui::Select` | `<select>` gốc |
| Ngày | `crate::ui::DateField` | `<input type="date">` |
| Chọn file | `crate::ui::FileZone` | `<input type="file">` trần |
| Hai lựa chọn đối lập | `.seg` + `.seg-item` (`aria-pressed`) | radio gốc |
| Trạng thái | `Pill { tone, label }` (tone: ok · warn · bad · info · neutral) | chữ tô màu trần |
| Hàng lọc | `div.toolbar` (đã có rule width cho `.inp`, `.sel`) | `div.filters` chứa control |

Lý do: control gốc mở menu của hệ điều hành, đổi thứ tự ngày theo locale máy, và cao
~21px trong khi mọi control khác là 36px. Một màn có hai kiểu control đọc như hai sản phẩm
ghép lại. Cần xem nhiều trạng thái thì dựng **mỗi trạng thái một ví dụ tĩnh**.

## 2. Nút

Bốn dạng, không hơn: `.btn.primary` (việc chính), `.btn` (viền), `.btn.ghost` (toolbar/hàng),
`.btn.danger` (việc phá huỷ). Mỗi màn **đúng một** `.primary`.

- `.btn` = 36px cho form/toolbar; `.btn.sm` = 32px cho hàng bảng và hàng gọn.
- Trong cùng một hàng, mọi control cùng chiều cao (đừng trộn 36 và 32).
- Nút trong hàng nhập liệu không được trông như ô nhập: nếu nó là việc chính thì `.primary`,
  nếu không thì thu nhỏ và đặt cuối hàng.
- **Icon** luôn qua `crate::ui::Icon { name }`, tên phải có trong catalogue dùng chung
  (`rust/wms-ui/src/icon.rs`) — tên lạ render rỗng, `style_contract` là cổng bắt. Không vẽ SVG
  inline trong màn.
- **Nút icon-only** (không chữ) bắt buộc `aria-label` + `title`, và chỉ dùng cho control trong
  hàng actions của đầu trang (Refresh, Columns, mở cửa sổ phụ, Import/Export). Mọi nút trong
  `.head-actions` cùng MỘT chiều cao (32px), kể cả trang compact — đừng để tab này to hơn tab kia.
  Việc có hệ quả mà không nằm trong hàng actions (form, dialog, hàng nhập liệu) giữ chữ.

## 3. Bảng

- Bảng dữ liệu nằm trong `.card`, dùng `.tbl`; tiêu đề cột sticky sẵn. Cần cuộn ngang thì bọc `.tbl-wrap`.
- Cột hành động dùng `.action-cell` (đã ghim phải khi bảng rộng hơn khung).
- **Không đặt popover hay dropdown mở ra bên trong `.tbl-wrap`**: vùng `overflow` sẽ cắt menu. Bảng nhỏ thì bỏ wrapper cuộn; bảng lớn thì đưa menu ra panel nổi ngoài bảng (`.dc-picker-panel`, `.filter-panel`).
- Vùng ghim trái phải rộng **đúng bằng bảng của nó** (`width: max-content`), không cộng cứng từng cột.
- Số trong bảng dùng `.num` (tabular), cột đếm thì canh theo header cùng cột.

## 4. Lưới lớn (hàng trăm dòng × hàng chục cột)

| Thay đổi | Nơi sửa trong `rust/wms-desktop/src/grid/` |
|---|---|
| Data Control 104 cột, Fit-up, Visual, NDT Report, Weld Summary | [master.rs](../rust/wms-desktop/src/grid/master.rs) dùng chung `MasterGrid` với `MasterGridKind` |
| Hàng, cột, vùng hiển thị, giá trị đang nhập | [model.rs](../rust/wms-desktop/src/grid/model.rs) |
| Phím, vùng chọn, trạng thái trang tính | [state.rs](../rust/wms-desktop/src/grid/state.rs) |
| Bảng một vùng hoặc ghim cột, chọn cột, phân trang | [view.rs](../rust/wms-desktop/src/grid/view.rs) dùng `render_flat_sheet` hoặc `render_split_sheet` |
| Commit ô, paste, fill down, ghi hàng loạt | [outbox.rs](../rust/wms-desktop/src/grid/outbox.rs) và [quy tắc đồng bộ](desktop-sync-rules.md) |

- Chỉ render các dòng trong khung nhìn: `grid::row_window`, hàng đệm đầu bảng + `padding-bottom`
  cho phần sau để chiều cao cuộn không đổi. Mục tiêu: ≤ khoảng 50 dòng trong DOM.
- Đo trước khi tối ưu: `PerformanceObserver` cho `longtask` qua cổng devtools (`WMS_DEVTOOLS_PORT`).
- Ô đang sửa phải luôn nằm trong window, kể cả khi đã cuộn đi chỗ khác.
- Text đang gõ nằm ở signal `draft`, không ở `ActiveCell`; mọi chỗ ra quyết định phải gọi
  `grid::fold_draft` trước khi đọc `cell.draft` hoặc `dirty()`, kể cả keydown, blur và click sang ô khác.
  Chỉ `ActiveCellInput` đọc signal khi render để việc gõ không dựng lại cả bảng.
  Giữ test cho `fold_typed` và hành vi chuyển ô trong [grid/tests.rs](../rust/wms-desktop/src/grid/tests.rs).

## 5. Lớp nổi

- Dialog: `.scrim` + `.dialog` (bên trong: `header`, `.dialog-body`, `.dialog-actions`).
- Panel chọn / menu nhanh của một dòng: `.dc-picker-panel` hoặc `.filter-panel` (fixed, không bị cắt).
- Popover nhỏ (`.sel-pop`) chỉ dùng khi khối cha không có `overflow` cắt.
- Đóng được bằng Esc và click ra scrim; focus quay về chỗ đã mở nó.
- Chỉ lớp nổi mới có bóng; card trong trang thì không.

## 6. Chữ và số

- **Tối thiểu 12px.** Thang đang dùng: 11–12 (nhãn phụ, tối thiểu), 13 (thân), 14 (form), 15 (tên khối), 20 (tiêu đề màn), 28 (số liệu).
- Đếm dùng `ui::counted(n, "row")` → "1 row" / "5 rows"; không viết "(s)".
- **Một thông tin một chỗ.** Số trang đã có ở pager thì đừng lặp ở toolbar; số đã có ở dòng phụ thì đừng lặp trong khối.
- Ngày hiện dạng `yyyy-mm-dd` (đúng dạng API nhận), không theo locale máy.
- Trạng thái rỗng / đang tải / lỗi: `EmptyState`, `SkeletonRows`, `Forbidden`, `.banner` / `.banner.blocked`.
- Copy có số ít/số nhiều: viết cả hai nhánh, đừng ghép chuỗi "(s)".

## 7. Màu và khoảng cách

- Chỉ dùng `var(--token)`. Mã hex viết cứng phải có lý do trong comment (ví dụ màu nền hover của nút danger).
- Trạng thái dùng cặp `--*-soft` (nền) + `--*-ink` (chữ); không tô đậm cả khối.
- Màu nhấn `--primary`/`--primary-action` chỉ cho việc chính và trạng thái đang chọn; màn đang chọn trong sidebar là trung tính.
- Khoảng cách theo thang 4px (`--space-1..8`), bo góc `--r-sm` (8) / `--r-lg` (12).

## 8. Cửa sổ và môi trường

- Sau đăng nhập, `ProjectGate` chỉ đánh dấu dòng đang chọn. Nút **Enter project** mới gọi `on_enter`, chọn dự án và mở shell. Không tự vào dự án khi khởi tạo. Muốn đổi dự án phải đăng xuất rồi đăng nhập lại.
- [window.rs](../rust/wms-desktop/src/window.rs) quản lý từng `VirtualDom` riêng. Chia sẻ `AppServices`, một outbox và kênh `OnceLock<broadcast::Sender<WindowEvent>>` cho cả process. Không truyền signal qua cửa sổ. Await `new_window` trong task đã spawn để tránh tái nhập WebView2.

- Cửa sổ mở ra phải **vừa vùng làm việc** (đừng ép `inner_size` lớn hơn màn hình trừ taskbar), nếu không toast ở đáy bị che.
- Mọi script khởi chạy server/desktop/test phải ẩn cửa sổ console.
- Mỗi màn có **đúng một** nút mở cửa sổ phụ, nằm ở hàng actions của đầu trang. Không đặt lại ở
  sidebar hay chỗ khác: cùng một việc chỉ một chỗ.
- Cửa sổ phụ là chính màn đó: không thanh chọn tab, không nút đóng riêng (nút X của Windows là đủ),
  và không có nút mở cửa sổ phụ trong đầu trang của nó.
- Nhiều cửa sổ trong MỘT process: kênh sự kiện giữa các cửa sổ phải là static của process; tạo
  kênh trong thân component là mỗi lần render một kênh mới và receiver cũ mất. Màn nhận sự kiện
  remount qua danh sách một phần tử có `key`. Đăng xuất/hết hạn phiên thì đóng mọi cửa sổ phụ.

## 9. Cổng trước khi giao

Từ gốc repo, dùng môi trường và bộ kiểm tra đầy đủ trong [AGENTS.md](../AGENTS.md).
Chạy hẹp trong lúc sửa bằng `cargo test --manifest-path rust/Cargo.toml -p wms-desktop style_contract`
hoặc `cargo test --manifest-path rust/Cargo.toml -p wms-desktop grid::`.
Với thay đổi lưới, kiểm tra gõ rồi Enter, Tab, click sang ô khác, cuộn và paste nhiều dòng. Thử cả cửa sổ phụ và kiểm tra không gửi lặp.

1. Chạy **app thật** và xem ảnh chụp từng màn, không chỉ đọc code (`WMS_DEVTOOLS_PORT` + `Page.captureScreenshot`).
2. Trả lời nhanh: còn control gốc nào? hàng nào lệch chiều cao? nút nào cùng mức nhấn? chữ nào dưới 12px? popover nào có thể bị cắt? thông tin nào lặp?
3. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace -j 2`.
4. Khi đổi số test, cập nhật **AGENTS.md, README.md và README.vi.md** trong cùng commit.
5. Màn mới có dữ liệu mẫu: seed qua API thật (không chèn SQL sau lưng server), và dọn dữ liệu thử sau khi xong.
