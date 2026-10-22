-- ============================================================================
--  WMS — migration 0002: phiên đăng nhập + phạm vi dự án
--  Hệ thống quản lý dự án hàn — multi-user, server-first, 1 database
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  0001 dựng schema nghiệp vụ. Đăng nhập là thứ khác — nó cần một bảng
--  "phiên nào đang sống" mà không bảng nào của 0001 giữ được, vì hệ cũ là
--  app MỘT người trên MỘT máy. WMS mới là nhiều người, nhiều thiết bị ⇒
--  server phải biết phiên nào còn sống, hết hạn lúc nào, và ai được thấy
--  dự án nào.
--
--  QUY TẮC (giữ đúng quy ước của 0001):
--  - KHÔNG có BEGIN;/COMMIT;. Runner tự bọc transaction quanh mỗi file
--    (Migration.cs → EnsureNoTransactionControl) ⇒ một COMMIT bên trong file
--    sẽ kết thúc transaction của runner và làm mất tính nguyên tử.
--  - IF NOT EXISTS ở mọi CREATE TABLE/CREATE INDEX ⇒ chạy lại được nhiều lần.
--  - FK thật, thứ tự tạo tôn trọng FK.
--  - 2 bảng này là BẢNG HẠ TẦNG, không phải bảng nghiệp vụ: không thuộc mô
--    hình A/B của api-contract §1.2, không xoá mềm, không sinh 409. Cột
--    `version` ở đây là bộ đếm sửa đổi của bản ghi, KHÔNG phải cơ chế xung
--    đột của mô hình B — không endpoint nào của api-contract dùng nó.
-- ============================================================================


-- ============================================================================
--  auth_session — MỘT phiên đăng nhập = MỘT access token + MỘT refresh token
-- ============================================================================

-- CHỈ LƯU HASH, KHÔNG LƯU TOKEN GỐC. Token rời server đúng một lần (trong
-- response) rồi sống trong header `Authorization`, trong log của proxy, trong
-- lịch sử trình duyệt. Nếu DB bị lấy, kẻ xấu có một danh sách hash — mà
-- hash thì không dùng để đăng nhập được, chỉ token gốc mới dùng được, và
-- token gốc không còn nằm trong DB. Cùng lý do mật khẩu cũng chỉ lưu hash
-- (PasswordHasher); ở đây rẻ hơn vì token vốn đã ngẫu nhiên ⇒ không cần
-- salt, không cần stretching.
--
-- `access_token_hash` / `refresh_token_hash` UNIQUE: một token là một phiên,
-- tra cứu bằng hash là tra cứu bằng chính token ⇒ không cần index theo id
-- để tìm phiên của một request.
--
-- KHÔNG có `created_by`: người tạo phiên chính là `user_id` — không có ai
-- khác để ghi. (`updated_by` thì có: ví dụ khi quản trị viên thu hồi phiên.)
CREATE TABLE IF NOT EXISTS auth_session (
    id                 BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id             BIGINT NOT NULL REFERENCES org(id),
    user_id            BIGINT NOT NULL REFERENCES app_user(id),
    access_token_hash  TEXT NOT NULL,
    refresh_token_hash TEXT NOT NULL,
    issued_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    access_expires_at  TIMESTAMPTZ NOT NULL,
    refresh_expires_at TIMESTAMPTZ NOT NULL,
    last_used_at       TIMESTAMPTZ,
    revoked_at         TIMESTAMPTZ,
    revoked_reason     TEXT,
    device_label       TEXT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by         BIGINT REFERENCES app_user(id),
    version            INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_auth_session_access_token
    ON auth_session (access_token_hash);
CREATE UNIQUE INDEX IF NOT EXISTS idx_auth_session_refresh_token
    ON auth_session (refresh_token_hash);

-- "Các phiên của user này" — mỗi request xác thực đều đi qua đây, và khi
-- thu hồi toàn bộ phiên cũng đi qua đây.
CREATE INDEX IF NOT EXISTS idx_auth_session_user ON auth_session (user_id);
-- Quét các phiên đã bị thu hồi (báo cáo, dọn dẹp, điều tra).
CREATE INDEX IF NOT EXISTS idx_auth_session_revoked ON auth_session (revoked_at);
-- Dọn các phiên hết hạn: quét theo refresh_expires_at rồi DELETE.
CREATE INDEX IF NOT EXISTS idx_auth_session_refresh_expires
    ON auth_session (refresh_expires_at);


-- ============================================================================
--  project_access — người dùng này được thấy dự án nào
-- ============================================================================

-- Đây là phạm vi ĐỌC, khác với 4 verb phá huỷ dữ liệu của AccessRules.
-- `project.code` là citext ⇒ so khớp không phân biệt hoa/thường; luật so
-- khớp nằm ở WMS.Domain (SessionRules.CanAccessProject) để server và
-- trình duyệt nói chung một lời, đúng như mọi luật khác của hệ mới.
--
-- KHÔNG có `id`: cặp (user_id, project_id) BẢN CHẤT của quan hệ — cấp một
-- lần là một dòng, cấp lại là UPDATE chứ không phải dòng thứ hai.
--
-- Admin không cần dòng ở đây: SessionRules cho Admin thấy mọi dự án
-- (xem comment ở đó — đó là quyết định của tác giả, không phải đặc tả).
-- Dòng của Admin vẫn vô hại.
--
-- `org_id` ở đây là để lọc theo tổ chức được nhanh; user đã mang org_id
-- ⇒ tổ chức của user là duy nhất, thêm org_id vào khoá chính chỉ lặp lại
-- cùng một thông tin.
CREATE TABLE IF NOT EXISTS project_access (
    org_id     BIGINT NOT NULL REFERENCES org(id),
    user_id    BIGINT NOT NULL REFERENCES app_user(id),
    project_id BIGINT NOT NULL REFERENCES project(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1,
    CONSTRAINT pk_project_access PRIMARY KEY (user_id, project_id)
);

-- Truy vấn ngược: "ai được thấy dự án này" — khoá chính dẫn bằng user_id
-- nên không phục vụ được câu hỏi đó.
CREATE INDEX IF NOT EXISTS idx_project_access_project ON project_access (project_id);
