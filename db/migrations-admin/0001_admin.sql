-- ============================================================================
--  WMS Admin Panel — migration 0001: nền tảng panel quản trị
--  Chạy bởi `WMS.Admin --migrate`, ledger RIÊNG (admin_schema_migration).
--
--  VÌ SAO LÀ LEDGER RIÊNG:
--  Panel và WMS.Server là hai process, triển khai hai bước. Nếu cùng một
--  ledger thì panel chạy --migrate có thể nhảy vào giữa hai lần migrate của
--  server, và một trong hai bên sẽ tưởng schema đã đủ trong khi nó chưa. Mỗi
--  bên một ledger, mỗi bên chỉ tự lo phần của mình — hai bảng *_schema_migration
--  nằm cạnh nhau trong một database, không biết về nhau.
--
--  QUY TẮC (giữ đúng quy ước của db/migrations):
--  - KHÔNG có BEGIN;/COMMIT;. Runner tự bọc transaction quanh mỗi file.
--  - IF NOT EXISTS ở mọi CREATE TABLE/CREATE INDEX ⇒ chạy lại được nhiều lần.
--  - Chỉ mật khẩu và token-hashes được lưu; token gốc rời server một lần.
--  - Tài khoản của panel (admin_*) tách hoàn toàn khỏi tài khoản của app
--    thao tác (app_user): một người có thể có cả hai, và hai cái khoá là hai
--    cái khoá — mất một không mở được cái kia.
-- ============================================================================

-- citext cho username: "Admin" và "admin" là một tài khoản. 0001 của WMS đã
-- enable extension này, nhưng panel có thể chạy --migrate TRƯỚC server trên
-- một database còn trống ⇒ phải tự lo cho mình. IF NOT EXISTS ⇒ vô hại.
CREATE EXTENSION IF NOT EXISTS citext;


-- ============================================================================
--  admin_user — TÀI KHOẢN ĐĂNG NHẬP PANEL
-- ============================================================================

-- `is_superadmin`: lá cờ thay cho vai trò. SuperAdmin có mọi quyền panel mà
-- không cần dòng gán nào, và là TÀI KHOẢN VỆ SINH: guard trong code không cho
-- tắt/thăng cấp SuperAdmin còn hoạt động CUỐI CÙNG — nếu cho thì một bước
-- chỉnh nhầm trong trang quản trị là khoá cả hệ thống ra ngoài.
-- Lockout giống app_user: failed_attempts + locked_until, luật chung một file
-- (LoginPolicy) — vì lý do khoá 5 lần sai là lý do khoá một tài khoản nào khác.
CREATE TABLE IF NOT EXISTS admin_user (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username        citext NOT NULL UNIQUE,
    display_name    TEXT NOT NULL DEFAULT '',
    password_hash   TEXT NOT NULL,
    is_active       BOOLEAN NOT NULL DEFAULT TRUE,
    is_superadmin   BOOLEAN NOT NULL DEFAULT FALSE,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until    TIMESTAMPTZ,
    last_login_at   TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES admin_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES admin_user(id),
    version         INTEGER NOT NULL DEFAULT 1
);


-- ============================================================================
--  admin_role / admin_role_permission / admin_user_role / admin_user_permission
--  PHÂN QUYỀN PANEL: vai trò (gói quyền dùng lại) ∪ quyền gán TRỰC TIẾP
-- ============================================================================

-- Quyền hiệu dụng = hợp của (quyền các vai trò user giữ) và (quyền gán trực
-- tiếp). SuperAdmin bỏ qua cả hai. Catalogue quyền nằm ở CODE
-- (WMS.Admin.Security.PanelPermission); key lạ trong bảng bị bỏ qua khi kiểm
-- tra — bảng là bản gán, không phải nguồn thật của catalogue.
CREATE TABLE IF NOT EXISTS admin_role (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name        citext NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    is_system   BOOLEAN NOT NULL DEFAULT FALSE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    version     INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS admin_role_permission (
    role_id        BIGINT NOT NULL REFERENCES admin_role(id) ON DELETE CASCADE,
    permission_key TEXT NOT NULL,
    PRIMARY KEY (role_id, permission_key)
);
CREATE INDEX IF NOT EXISTS idx_admin_role_permission_role
    ON admin_role_permission (role_id);

CREATE TABLE IF NOT EXISTS admin_user_role (
    user_id BIGINT NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    role_id BIGINT NOT NULL REFERENCES admin_role(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, role_id)
);
CREATE INDEX IF NOT EXISTS idx_admin_user_role_role ON admin_user_role (role_id);

CREATE TABLE IF NOT EXISTS admin_user_permission (
    user_id        BIGINT NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    permission_key TEXT NOT NULL,
    PRIMARY KEY (user_id, permission_key)
);


-- ============================================================================
--  admin_session — PHIÊN ĐĂNG NHẬP PANEL
-- ============================================================================

-- Cookie HttpOnly chỉ mang token ngẫu nhiên; token gốc KHÔNG lưu — bảng lưu
-- hash, so khớp bằng hash (cùng lý do và cùng cách auth_session của 0002).
-- Thu hồi phiên = revoked_at; hết hạn = expires_at; dọn định kỳ theo hai cột đó.
CREATE TABLE IF NOT EXISTS admin_session (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id        BIGINT NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    token_hash     TEXT NOT NULL UNIQUE,
    issued_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at     TIMESTAMPTZ NOT NULL,
    last_used_at   TIMESTAMPTZ,
    revoked_at     TIMESTAMPTZ,
    revoked_reason TEXT,
    ip             TEXT,
    user_agent     TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_admin_session_user ON admin_session (user_id);
CREATE INDEX IF NOT EXISTS idx_admin_session_expires ON admin_session (expires_at);


-- ============================================================================
--  admin_audit_log — AI LÀM GÌ, LÚC NÀO, TỪ IP NÀO
-- ============================================================================

-- Mọi hành động đổi dữ liệu hoặc điều khiển server của panel đều ghi một dòng
-- TRƯỚC khi trả kết quả cho người bấm. Chỉ thêm (append-only): không có
-- UPDATE/DELETE trong code, không có version — một nhật ký có thể sửa được
-- không phải là nhật ký.
CREATE TABLE IF NOT EXISTS admin_audit_log (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    actor_id   BIGINT REFERENCES admin_user(id),
    actor_name TEXT NOT NULL,
    action     TEXT NOT NULL,
    target     TEXT,
    detail     JSONB,
    ip         TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- Màn hình nhật ký luôn mở trang MỚI NHẤT trước.
CREATE INDEX IF NOT EXISTS idx_admin_audit_log_created ON admin_audit_log (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_admin_audit_log_actor ON admin_audit_log (actor_id);


-- ============================================================================
--  admin_state — TRẠNG THÁI CỦA PANEL LƯU Ở ĐÂU
-- ============================================================================

-- PID của tiến trình WMS.Server mà panel đã bật. Vì sao phải là bảng mà không
-- phải biến trong bộ nhớ: panel restart (cài bản mới, máy khởi động lại) là
-- chuyện thường, và một PID nằm trong biến thì panel mới KHÔNG BIẾT tiến trình
-- cũ của panel cũ đang chạy — nó mất quyền tắt thứ mình đã bật.
CREATE TABLE IF NOT EXISTS admin_state (
    key        TEXT PRIMARY KEY,
    value      JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
