-- WMS Manager dùng chung PostgreSQL với panel, nhưng vẫn cần lưu lịch sử
-- backup. Bảng này trước đây chỉ tồn tại trong SQLite admin.db của manager; khi
-- chuyển backend sang PostgreSQL, dữ liệu phải có một nơi sống chung với các
-- bảng admin_* chứ không phải một database quản trị thứ hai.
--
-- actor_id không khóa ngoại sang admin_user: bản sao backup có thể tồn tại lâu
-- hơn tài khoản đã tạo nó, và xoá user không được phép xoá bằng chứng về ai
-- đã chạy backup.
CREATE TABLE IF NOT EXISTS backup_history (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    file_path     TEXT NOT NULL,
    sha256        TEXT NOT NULL,
    size_bytes    BIGINT NOT NULL,
    database_name TEXT NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor_id      BIGINT
);

CREATE INDEX IF NOT EXISTS idx_backup_history_created
    ON backup_history (created_at DESC);
