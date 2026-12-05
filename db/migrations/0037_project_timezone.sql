-- 0037 — Múi giờ của dự án.
-- Ngày công việc/ngày hiển thị phải theo giờ dự án, không theo giờ máy chủ.
-- Giá trị là tên IANA; application kiểm tra trước khi ghi, DB chỉ chặn chuỗi rỗng.

ALTER TABLE project ADD COLUMN IF NOT EXISTS timezone TEXT NOT NULL DEFAULT 'Asia/Ho_Chi_Minh';
ALTER TABLE project DROP CONSTRAINT IF EXISTS project_timezone_shape;
ALTER TABLE project ADD CONSTRAINT project_timezone_shape
    CHECK (btrim(timezone) <> '' AND length(timezone) <= 64);
