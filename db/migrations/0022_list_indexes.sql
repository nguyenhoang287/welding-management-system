-- Index cho các danh sách org-scoped đọc nhiều nhất nhưng chưa có index dẫn bằng org_id.
-- Không đổi schema, chỉ thêm index; chạy lại an toàn nhờ IF NOT EXISTS.

-- audit_log là bảng append-only lớn nhất: mỗi write thêm một dòng. Danh sách
-- luôn lọc org_id và sắp created_at DESC, nhưng 0001 chỉ có index bắt đầu bằng
-- created_at/entity, nên PostgreSQL đọc rồi mới loại các tổ chức khác.
CREATE INDEX IF NOT EXISTS idx_audit_log_org_created
    ON audit_log (org_id, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_audit_log_org_entity
    ON audit_log (org_id, entity, entity_id, created_at DESC);

-- Task list: WHERE org_id AND deleted_at IS NULL
-- ORDER BY (status = 'Done'), due_date NULLS LAST, id. Index biểu thức khớp
-- đúng thứ tự sắp xếp nên bỏ được bước sort toàn bộ.
CREATE INDEX IF NOT EXISTS idx_task_org_open_due
    ON task (org_id, ((status = 'Done')), due_date ASC NULLS LAST, id)
    WHERE deleted_at IS NULL;

-- Notification history: danh sách lọc org_id và sắp sent_at DESC, id DESC.
CREATE INDEX IF NOT EXISTS idx_notification_org_sent
    ON notification_history (org_id, sent_at DESC, id DESC);
