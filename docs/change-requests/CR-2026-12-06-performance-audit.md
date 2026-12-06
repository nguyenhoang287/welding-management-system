# CR-2026-12-06 · Tối ưu hiệu năng theo audit (P0–P4)

| Trường | Giá trị |
|---|---|
| **Mã CR** | CR-2026-12-06-performance-audit |
| **Ngày tạo** | 06/12/2026 |
| **Trạng thái** | Chờ duyệt (code đã xong, gate xanh, chưa commit) |
| **Loại** | Refactor hiệu năng + tối ưu truy vấn — **không đổi hợp đồng API, không có migration** |
| **Phạm vi** | `wms-api`, `wms-core`, `wms-desktop`, `wms-file`, `wms-server`, `wms-storage`, `wms-sync` |
| **Baseline** | commit local `main`, workspace 668 PASS |
| **Kết quả** | workspace **675 PASS / 0 fail**, fmt/check/clippy/deny PASS, `check-baseline.py` PASS |
| **Liên quan** | WIP WPS register trong cùng working tree **KHÔNG thuộc CR này** |

> **Ghi chú phạm vi:** working tree đang chứa hai thay đổi độc lập — (1) WPS register
> (`wps_document`/`wps_revision`, migration `0040`/`0041`, `register_import`/`register_export`,
> `wps_write` test…) do phiên làm việc khác tạo ra, và (2) CR này. CR này **chỉ** mô tả nhóm (2).
> Khi commit phải tách hai nhóm, nếu không review sẽ lẫn.

---

## 1. Bối cảnh

Một audit read-only trên 11 crate (~216 file nguồn) tìm ra các điểm nóng hiệu năng. Gate lúc đó
đang xanh, nên đây là nợ kiến trúc chứ không phải lỗi lint. Năm điểm có đòn bẩy lớn nhất:

1. Mỗi request xác thực tốn 3 SELECT + 1 UPDATE + 1 query project codes, trong đó UPDATE nằm trên
   **đường đọc**.
2. Cache read-model QC bị xoá **toàn cục** sau mọi request ghi — kể cả ghi thất bại, kể cả login.
3. Grid Data Control/QC dựng lại toàn bộ 200 dòng × 104 cột mỗi keystroke; ô search bắn 1 request
   mỗi ký tự và response cũ có thể ghi đè kết quả mới.
4. Nhập hàng loạt: N dòng = N transaction SQLite + N HTTP tuần tự + 2 lần đọc toàn bộ outbox.
5. Xuất báo cáo: PDF shape chuỗi tăng dần O(n²) mỗi dòng; XLSX tạo `Format` mới cho từng ô và có
   hẳn pass thứ hai chỉ để đo width.

Mục tiêu CR: xử lý 5 điểm trên cùng các điểm phụ đã xác định, **không đổi hành vi nghiệp vụ**, giữ
gate xanh, và ghi lại rõ những thay đổi ngữ nghĩa (nếu có) để người review quyết định.

---

## 2. Danh mục thay đổi

### P1 — Quick wins

| # | Vị trí | Trước | Sau |
|---|---|---|---|
| P1.1 | [`report.rs`](../../rust/wms-file/src/report.rs) `write_structured_xlsx` | Mỗi ô tạo `Format::new()` (thêm `set_num_format` cho decimal/date/datetime) ⇒ 1,25 M format tạm cho bảng 50k×25; sau khi ghi còn một pass thứ hai gọi `cell.text()` cho mọi ô chỉ để đo width | 8 `Format` dựng một lần ngoài vòng lặp; width đo **ngay trong pass ghi** bằng `cell_text_len` không cấp phát |
| P1.2 | [`ui.rs`](../../rust/wms-desktop/src/ui.rs) `debounce_search` + [`data_control.rs`](../../rust/wms-desktop/src/data_control.rs) / [`qc_grid.rs`](../../rust/wms-desktop/src/qc_grid.rs) | `oninput` ghi thẳng vào signal mà loader đọc ⇒ 1 GET full page mỗi ký tự; response đến muộn vẫn `rows.set(...)` | `search` (ô nhập) tách khỏi `search_applied` (loader); debounce 250 ms chỉ áp dụng khi vẫn là giá trị mới nhất; thêm **generation token** latest-wins, response cũ không chạm rows/cache/loading |
| P1.3 | [`routes.rs`](../../rust/wms-server/src/routes.rs) `export_data_control` | Dựng workbook 104 cột ngay trên async worker | `tokio::task::spawn_blocking`, giống `export_joint_stages` đã làm |
| P1.4 | [`auth.rs`](../../rust/wms-server/src/auth.rs) `Sessions::resolve` | `UPDATE auth_session SET last_used_at = now()` cho **mọi** request có token | Chỉ ghi khi `last_used_at` cũ hơn 5 phút (điều kiện trong SQL, vẫn best-effort) |
| P1.5 | [`main.rs`](../../rust/wms-desktop/src/main.rs) | `use_hook(|| SqliteStore::open_default())` chạy đồng bộ trên UI thread ngay frame đầu (create_dir_all, PRAGMA, ALTER TABLE) | Frame đầu render với store in-memory; store thật mở bằng `spawn_blocking`, chỉ ghi đè khi signal **vẫn** là fallback (không clobber store của phiên đã restore) |
| P1.6 | [`lib.rs`](../../rust/wms-api/src/lib.rs) `RequestBody` | `Vec<u8>`, clone toàn bộ body mỗi lần gửi và lần nữa khi refresh 401 | `bytes::Bytes` — clone O(1), reqwest nhận trực tiếp |

### P2 — Server hot path

| # | Vị trí | Trước | Sau |
|---|---|---|---|
| P2.1 | [`auth.rs`](../../rust/wms-server/src/auth.rs) `Sessions::resolve` | 2 SELECT tuần tự (session, rồi user) + so `org_id` trong Rust | **1 SELECT** join `auth_session` ⟕ `app_user` với fence `u.org_id = s.org_id`; hành vi với user inactive/lệch org/không tồn tại không đổi (đều trả `None`) |
| P2.2 | [`router.rs`](../../rust/wms-server/src/routes/router.rs) | Xoá cache QC sau **mọi** non-GET, kể cả ghi lỗi | Chỉ xoá khi response thành công — write rollback không còn làm lạnh cache của tất cả project |

### P3 — Desktop data path

| # | Vị trí | Trước | Sau |
|---|---|---|---|
| P3.1 | [`wms-sync/lib.rs`](../../rust/wms-sync/src/lib.rs), [`wms-storage/lib.rs`](../../rust/wms-storage/src/lib.rs), [`grid.rs`](../../rust/wms-desktop/src/grid.rs) | Mỗi patch paste = 1 transaction + 1 lần `SELECT COUNT(*)` toàn outbox; sau drain đọc lại **toàn bộ** queue kèm body chỉ để phân loại vài `resource_key` | `SyncStore::enqueue_batch` (đếm 1 lần + 1 transaction, **all-or-nothing** khi vượt `MAX_QUEUE_LENGTH`); `SyncStore::pending_by_keys` (`WHERE resource_key IN (…)`); `grid.rs` dùng cả hai |
| P3.2 | [`wms-api/lib.rs`](../../rust/wms-api/src/lib.rs) `drain_outbox` | Gửi tuần tự từng entry; một lỗi transport dừng cả lượt | Mỗi `resource_key` là một **chain** tuần tự; các chain chạy song song có giới hạn (`DRAIN_CONCURRENCY = 4`) qua `buffer_unordered`; phân loại lỗi giữ nguyên 100% |
| P3.3 | [`grid.rs`](../../rust/wms-desktop/src/grid.rs), [`data_control.rs`](../../rust/wms-desktop/src/data_control.rs), [`qc_grid.rs`](../../rust/wms-desktop/src/qc_grid.rs) | Mỗi keystroke ghi thẳng vào `ActiveCell` mà thân render đọc ⇒ Dioxus dựng lại 200 dòng × 104 cột × 2 pane mỗi ký tự | Text đang gõ tách sang signal `draft`; `<input>` chuyển vào component `ActiveCellInput` (chỉ nó subscribe `draft`); `fold_draft` chép draft vào `ActiveCell` **một lần** tại các điểm quyết định (keydown, blur). `<input>` của pane trái + phải giữ nguyên markup/handler; click-to-edit nạp draft từ giá trị ô |

### P4 — Report / import pipeline

| # | Vị trí | Trước | Sau |
|---|---|---|---|
| P4.1 | [`report.rs`](../../rust/wms-file/src/report.rs) `fit_lines` | Mỗi từ lại `shaper.shape()` **toàn bộ** chuỗi đã cộng dồn ⇒ O(n²) shaping mỗi dòng; header còn bị shape lại lúc vẽ | `wrap_to_width(lines, width, measure)`: dòng vừa width tốn **1 lần đo**, dòng phải cắt **binary search** tiền tố lớn nhất. `fit_lines` chỉ truyền closure đo của `LineShaper` |
| P4.2 | [`data_control_import.rs`](../../rust/wms-core/src/imports/data_control_import.rs), [`imports.rs`](../../rust/wms-core/src/imports.rs) | Mỗi dòng header quét 104 cột catalogue × normalize lại **từng ô** (≈216k lần normalize); `ImportCells::text` clone ô rồi `read` trim tạo `String` thứ hai | Catalogue normalize **1 lần/import**; mỗi dòng normalize từng ô **1 lần** vào map rồi tra key; `ImportCells::text` trả `&str`, `read` chỉ còn **1 cấp phát** |
| P4.3 | [`weld_summary.rs`](../../rust/wms-server/src/weld_summary.rs), [`qc_data.rs`](../../rust/wms-server/src/qc_data.rs) | Mỗi lần bấm trang / đổi filter chạy lại 6 query project-wide + `derive_flow` cho **mọi** joint, rồi mới `skip/take` | `derived_rows` cache theo `(project_id, generation)` dùng chung generation với cache QC; filter `drawing/q/holder/stage` chạy trên DTO đã suy dẫn (không đổi ngữ nghĩa lọc). Thêm `qc_data::generation()` |
| P4.4 | [`qc/approval.rs`](../../rust/wms-server/src/qc/approval.rs), [`qc.rs`](../../rust/wms-server/src/qc.rs) | `map_evidence_rows` gọi `joint_evidence` cho **từng** joint chưa có trong map = 5 round-trip/joint (spool 50 joint ≈ 250 query trong 1 transaction) | `joint_evidence_batch`: 4 statement cho **toàn bộ** target, dùng `unnest($2::citext[], $3::citext[])`; requirement vẫn đi qua đúng `wms_core::quality::required_methods` |

### Docs

| File | Thay đổi |
|---|---|
| [`AGENTS.md`](../../AGENTS.md) | Gate gần nhất: 668 → **675 PASS**, wms-desktop 102 → 105, wms-api 21 → 22, wms-file 15 → 16, wms-storage 11 → 13 |
| [`README.md`](../../README.md) | Bảng Quality: 668 → **675 PASS** |

---

## 3. Thay đổi hợp đồng / ngữ nghĩa cần review

CR này **không** đổi HTTP contract, không đổi schema, không đổi env var, không đổi catalogue quyền.
Nhưng có 6 thay đổi ngữ nghĩa nội bộ mà reviewer phải chấp nhận:

| # | Thay đổi | Ảnh hưởng | Đánh giá |
|---|---|---|---|
| S1 | `drain_outbox`: một lỗi transport không còn chặn **mọi** hàng, chỉ chặn việc **khởi động chain mới**. Hàng đang bay được hoàn tất và park kèm `next_retry_at` | Hàng đang bay trước đây ở `Pending`+`attempts=0`, nay là `Failed`+retry time (không mất dữ liệu) | Chấp nhận: không thể huỷ request đã gửi. Test `a_transport_failure_...` đã cập nhật theo hợp đồng mới |
| S2 | `last_used_at` của `auth_session` cập nhật tối đa 1 lần / 5 phút | Màn "phiên đang hoạt động" có thể hiển thị stamp cũ ≤ 5 phút | Chấp nhận: đây là stamp hoạt động, không phải dữ liệu nghiệp vụ; đổi lại hết WAL/row-lock mỗi GET |
| S3 | Cache QC chỉ bị xoá khi write thành công | Trước: write lỗi vẫn làm lạnh cache. Sau: cache giữ dữ liệu đúng của transaction đã rollback | Chấp nhận: write rollback không thay đổi dữ liệu, nên cache vẫn hợp lệ |
| S4 | `SyncStore` thêm 2 method bắt buộc (`enqueue_batch`, `pending_by_keys`) | Mọi implementor ngoài `SqliteStore` phải bổ sung. Trong repo chỉ có **một** implementor | Chấp nhận |
| S5 | `ImportCells::text` trả `&str` thay vì `String` | API `pub` của `wms-core`; 13 call-site trong repo đã sửa | Chấp nhận (nội bộ crate, không phải contract) |
| S6 | Weld Summary cache theo generation của cache QC | Một write thành công xoá cả hai cache (cùng generation) | Chấp nhận: nhất quán với policy invalidate hiện có |

### Không thay đổi
- Không có migration mới; `db/migrations` vẫn tới `0041`, 66 bảng.
- Không đổi route, payload, mã lỗi, `Idempotency-Key`, `X-Request-Id`.
- Không đổi `WMS_*` env var nào.
- Không đổi catalogue quyền / org fence / maker-checker.

### Dependency
| Crate | Thêm | Lý do |
|---|---|---|
| `wms-api` | `bytes = "1"` | Body clone O(1); reqwest đã dùng sẵn |
| `wms-api` | `futures-util = "0.3"` (std) | `buffer_unordered` cho drain; đã có trong graph |
| `wms-api` | — | `Cargo.lock` chỉ thêm 2 dòng deps, không thêm package mới |

---

## 4. Kiểm chứng

### Test mới (7 test, 668 → 675)

| Test | Crate | Chứng minh |
|---|---|---|
| `a_batch_is_all_or_nothing_when_the_queue_would_overflow` | wms-storage | Batch vượt giới hạn bị từ chối **toàn bộ**, không để lại nửa batch |
| `pending_by_keys_reads_only_the_named_rows` | wms-storage | Chỉ đọc đúng `resource_key` được hỏi, kể cả nhiều entry cùng key |
| `width_wrapping_matches_the_sequential_original` | wms-file | Output wrap **giống hệt** thuật toán tuần tự cũ trên corpus tiếng Việt × 8 mức width (kể cả width 0) |
| `independent_rows_drain_concurrently_but_one_row_stays_in_order` | wms-api | Server đếm peak in-flight ≥ 2 (song song thật) **và** `a1 < a2` (thứ tự trong một hàng) |
| `folding_gives_the_typed_text_to_the_cell_that_is_being_edited` | wms-desktop | Luật `fold_typed` của P3.3: ô đang sửa nhận text trên màn hình và `dirty()` bật |
| `folding_leaves_a_cell_that_is_not_being_edited_alone` | wms-desktop | Ô không ở chế độ sửa **không** bị ghi đè |
| `folding_the_same_text_is_not_a_change` | wms-desktop | Text không đổi (kể cả chỉ khác khoảng trắng) không tạo cảm giác "đã sửa" |

Test cập nhật: `a_transport_failure_is_retryable_and_holds_back_the_same_row` (theo S1).

### Gate đã chạy

```powershell
$env:CARGO_TARGET_DIR="C:/Users/NguyenHoang287/AppData/Local/Temp/opencode/wms-cargo-target"
$env:CARGO_BUILD_JOBS="2"
$env:WMS_TEST_CONNECTION="Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"
```

| Bước | Kết quả |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo check --workspace --all-targets` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| `cargo deny --config deny.toml check` | PASS — `advisories ok, bans ok, licenses ok, sources ok` |
| `cargo test --workspace -j 2` | **675 PASS / 0 fail** |
| `python scripts/check-baseline.py` | `baseline ok: migration 0041, tables 66, tests 675` |
| `python scripts/verify-api.py http://127.0.0.1:5233` (server read-only, `WMS_ENABLE_WRITES=false`) | PASS — `110 paths, 149 operations` · `Every route answered. 110 paths checked.` |

Phân bổ: wms-server 202 · wms-core 187 · wms-desktop 105 · wms-manager 54 · wms-sync 36 ·
wms-contract 26 · wms-api 22 · wms-file 16 · wms-storage 13 · wms-smoke 11 · wms-ui 3.

> `verify-api.py` báo 110 path / 149 operation, cao hơn con số 98/132 ghi trong `AGENTS.md`
> (05/12/2026) vì working tree đang có thêm route WPS register của WIP khác. CR này **không**
> thêm route nào; con số đó thuộc phạm vi WPS, không sửa trong CR.

### Chưa chạy (cần môi trường)
- Các smoke cần `WMS_PASSWORD` và tài khoản test được cấp (`wms-qc-smoke`, `wms-qc-import-smoke`,
  `wms-data-control-import-smoke`, `wms-register-smoke`, `wms-register-write-smoke`,
  `wms-idempotency-smoke`, `wms-cross-auth-smoke`) — CI/`verify-rust.ps1` phủ.
- `cargo deny --all-features` (CI chạy kèm `--all-features`; bản chạy local không có flag này).

### Kiểm chứng tay cho P3.3 (bắt buộc trước khi merge)

Refactor P3.3 chạm màn nhập liệu chính mà **không test tự động nào phủ** hành vi gõ/focus/paste,
nên nó phải được bấm tay theo checklist: [verify-p3.3-grid-manual.md](verify-p3.3-grid-manual.md)
(18 bước, gồm Enter/Tab/Escape/F2/Backspace/Delete, click-to-edit, blur-commit, copy/paste/fill,
ô read-only, cả hai pane, và cả 4 workbook).

Build dùng để kiểm:
`C:\Users\NguyenHoang287\AppData\Local\Temp\opencode\wms-cargo-target\debug\wms-desktop.exe`
(kèm `wms-server.exe` cùng thư mục, chạy `WMS_ENABLE_WRITES=true`).

**Trạng thái: code xong, gate xanh, CHỜ ký nhận tay.** Chưa verify ⇒ chưa nên merge riêng P3.3.

---

## 5. Rủi ro & giảm thiểu

| Rủi ro | Mức | Giảm thiểu |
|---|---|---|
| P4.1 wrap khác bản cũ do kerning/advance width | Trung bình | Test parity giữ nguyên bản tuần tự làm reference; các test render PDF thật (`pdf_has_magic_bytes…`, `pdf_repeats_headers…`) vẫn xanh |
| P3.2 drain song song làm đảo thứ tự hai write cùng hàng | Cao nếu sai | Chain theo `resource_key` giữ nguyên thứ tự; test mới khẳng định `a1 < a2`; các test cũ (`two_simultaneous_drains…`, `a_retryable_http_failure…`) vẫn xanh |
| P4.3 Weld Summary cache trả dữ liệu cũ | Trung bình | Dùng chung generation với cache QC (đã có cơ chế race: chỉ publish khi generation chưa đổi); `read_contract` + `production_write` xanh |
| P4.4 batch evidence lệch kết quả so với đọc từng joint | Trung bình | `qc_service` (append-only, maker-checker, org fence) xanh; requirement vẫn qua `wms_core::quality::required_methods` |
| P1.5 | store in-memory tạm thời ghi đè store của phiên restore | Thấp | Chỉ ghi đè khi `Arc::ptr_eq` với fallback |
| P1.2 debounce làm search "chậm" 250 ms | Thấp | Cố ý; Enter/click vẫn dùng giá trị đã áp dụng |
| P3.3 tách draft làm sai luồng sửa ô (mất ký tự, mất giá trị khi click-to-edit, blur không lưu) | **Cao** | Không test tự động nào phủ ⇒ bắt buộc chạy [checklist tay 18 bước](verify-p3.3-grid-manual.md) trước khi merge; rollback chỉ cần `git checkout` 3 file `wms-desktop/src/{grid,data_control,qc_grid}.rs` |

**Rollback:** revert theo từng phase (P1/P2/P3/P4 độc lập). Không có migration nên rollback không
cần thao tác dữ liệu. Riêng S4 (`SyncStore`) phải revert cùng P3.1.

---

## 6. Việc chưa làm (đề xuất CR sau)

| # | Hạng mục | Lý do hoãn |
|---|---|---|
| F1 | ~~P3.3 Grid edit isolation~~ | **Đã làm trong CR này** — chờ ký nhận tay theo [checklist](verify-p3.3-grid-manual.md) |
| F2 | **P2.2 Invalidation theo project** thay vì toàn cục | `JointFacts` đọc cả dữ liệu dùng chung (tên welder, WPS revision) ⇒ scope theo path có thể trả dữ liệu cũ. Cần bảng scope theo từng module + task-local marker trước khi làm. Hiện giữ mặc định global (đúng) nhưng đã giảm tần suất |
| F3 | API client: `project_path(code)` + `PageQuery` helper, deserialize thẳng `Items<T>` | Nợ bảo trì, không phải điểm nóng hiệu năng |
| F4 | Manager: gộp 2 backend SQLite/PostgreSQL (~9.8k dòng, ~380 câu SQL trùng), tách `App` 1.606 dòng/62 signal | Rủi ro cao, phải giữ parity 2 backend + checksum ledger |
| F5 | Virtualize grid theo viewport | Giải pháp dài hạn của F1 |

---

## 7. Checklist phê duyệt

- [ ] Chấp nhận 6 thay đổi ngữ nghĩa S1–S6 ở §3
- [ ] Chấp nhận thêm 2 dependency (`bytes`, `futures-util`) trong `wms-api`
- [ ] Xác nhận tách commit: CR này **không** gộp WIP WPS register
- [ ] Xác nhận số test mới 675 khớp `AGENTS.md` + `README.md` (đã kiểm bằng `check-baseline.py`)
- [ ] Quyết định F1 (grid) làm ngay hay để CR sau — **đã chọn làm ngay**, cần ký nhận tay
- [ ] Bấm đủ [checklist P3.3](verify-p3.3-grid-manual.md) trên `wms-desktop.exe` vừa build
