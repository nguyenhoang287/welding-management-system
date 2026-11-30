-- idempotency_record có sẵn user_id từ 0001 nhưng Begin chỉ ghi created_by.
-- Replay theo user phải đọc đúng người đã claim key, không suy ra từ audit column.
UPDATE idempotency_record
SET user_id = created_by
WHERE user_id IS NULL AND created_by IS NOT NULL;

-- Sau backfill, mọi request đã đăng nhập đều ghi user_id. NULL chỉ còn được phép
-- cho các endpoint ẩn danh (login/refresh), vốn không có tài khoản để gắn.
CREATE INDEX IF NOT EXISTS idx_idempotency_record_user_key
    ON idempotency_record (user_id, key);
