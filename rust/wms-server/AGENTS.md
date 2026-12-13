# API Axum · Thay đổi và kiểm chứng

Từ [gốc repo](../../AGENTS.md), đọc [hợp đồng API](../../docs/api-contract.md) §1, §3 theo nghiệp vụ và §6. Xem [luật nghiệp vụ](../wms-core/AGENTS.md) khi sửa QC, Production, WPS hoặc import.

## Khi thêm hoặc đổi endpoint

1. Bắt đầu từ [routes/router.rs](src/routes/router.rs). Đăng ký bằng `RouteBuilder` để Axum và OpenAPI cùng một nguồn. Tách `read_routes` và `write_routes`. Route dạng `{id}:verb` dùng `mount_public` với đúng đường dẫn công khai. Route có hai id số dùng `NumericIdPair`.
2. Tìm handler trong [routes/](src/routes/) và module nghiệp vụ tương ứng. DTO chung ở [wms-contract](../wms-contract/src/), client ở [wms-api](../wms-api/src/). Trước khi đổi quyền đọc [quản trị](../../docs/admin-panel.md) và [migration vai trò](../../db/migrations/0006_project_roles.sql).
3. Với phạm vi dự án, tìm project còn hiệu lực trong org trước. Gọi [permission_gate::ensure](src/permission_gate.rs) để kiểm tra membership và quyền. Dùng map theo request. Với URL chỉ có id, tra dự án của bản ghi rồi nạp quyền cho đúng dự án. Không dùng map toàn process. Test cả 404 khác org và 403 thiếu quyền trong cùng org.
4. Ghi qua [idempotency](src/idempotency.rs) cho mọi verb ghi. Đối chiếu chủ thể, `scope` (method + path) và `request_hash`. Replay trả chính xác bytes đã lưu. Sai scope/hash trả 409 `idempotency_key_reuse`. Vi phạm luật QC trả 422. Ghi [audit](src/audit.rs) cùng transaction, snapshot `before_doc` / `after_doc`, chỉ lưu khác biệt, password null.
5. Cập nhật [cache và change feed](../../docs/desktop-sync-rules.md) nếu dữ liệu đọc bị ảnh hưởng. [Dashboard](src/routes/dashboard.rs) dùng `production.view`, suy dẫn khi đọc. Tile certificate/task ở phạm vi công ty cần ghi rõ trên UI. Xem API §3.10 và D21.
6. Thêm test trong [tests/](tests/) hoặc cạnh module. Đối chiếu router khi bật và tắt ghi. Cập nhật mô tả liên quan và bảng §6 trong cùng commit, từ server vừa build. Chạy lệnh sau trên **server thử có bật ghi**.

```powershell
python scripts/verify-api.py http://127.0.0.1:5233 --update-docs
python scripts/verify-api.py http://127.0.0.1:5233 --check-docs
```

## Chạy đúng chế độ

- [Cấu hình](src/config.rs) cần `WMS_DATABASE_URL`. Chỉ `WMS_ENVIRONMENT=Development` có URL mặc định. `WMS_BIND` mặc định `127.0.0.1:5233`. [Migration](../../db/AGENTS.md) chạy trước khi bind. Thiếu `WMS_FILE_ROOT` thì thao tác file WPS cần kho nội dung trả 503.
- `WMS_ENABLE_WRITES` bật mặc định. `false|0|no` bỏ route ghi nghiệp vụ khỏi router và OpenAPI, đồng thời tắt ghi `export_log`. Các route xác thực vẫn có mặt. Không lấy số liệu read-only làm tổng toàn hệ thống.
- [Timeout DB](src/db.rs) theo ms, `WMS_DB_STATEMENT_TIMEOUT_MS` 60000, `WMS_DB_LOCK_TIMEOUT_MS` 5000, `WMS_DB_IDLE_IN_TRANSACTION_TIMEOUT_MS` 60000. Đặt 0 chỉ tắt giới hạn đó.
- Giữ `X-Request-Id` hợp lệ hoặc sinh UUID. Access log có method, path, status, elapsed_ms, user_id, org_id. Bỏ log hai probe `/healthz` và `/readyz`. Chỉ giới hạn drain 10 giây sau tín hiệu shutdown. [Manager](../../docs/admin-panel.md) chờ 15 giây.

## Smoke có tác động gì

Một [CLI](../wms-smoke/src/main.rs) với cú pháp `cargo run --manifest-path rust/Cargo.toml -p wms-smoke -- parity`. Dùng tài khoản thử qua `WMS_USERNAME`, `WMS_PASSWORD` và đúng `WMS_PROJECT`. Dự án mẫu mặc định của parity là `SAMPLE-20261130`.

| Lệnh | Đích và phạm vi |
|---|---|
| `parity` | `WMS_API_URL`, Admin với dự án có dữ liệu mối hàn. Đọc DTO, có đăng nhập, refresh và logout |
| `idempotency` | `WMS_RUST_URL`, thay đổi phiên của tài khoản thử |
| `cross-auth` | Cần thêm `WMS_REFERENCE_URL` tới host tham chiếu dùng chung kho phiên. Chỉ chạy khi có cả hai host |
| `qc-import`, `data-control-import` | `WMS_API_URL`, thử import không commit dữ liệu nhập. Export có thể ghi log |
| `qc`, `register`, `register-write` | **Ghi dữ liệu** qua `WMS_API_URL`. Chỉ dùng DB thử |
| `python scripts/verify-qc-data-control.py` | `WMS_API`, kiểm tra 104 cột, nhập thử và orphan |
| `python scripts/seed-data-control-sample.py SAMPLE-20261130` | **Ghi dữ liệu mẫu** qua `WMS_API` |

Kết thúc kiểm tra, dọn dữ liệu thử đã tạo. Tài khoản `wms-live-check*` phải bị vô hiệu hóa và không còn `auth_session`.
