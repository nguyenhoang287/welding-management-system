-- 0035 — Gán request NDT cho tài khoản nhà thầu đã tạo.
-- Cho phép màn QC lọc phạm vi: tài khoản role ndt-contractor chỉ thấy lượt do
-- chính họ tạo hoặc thuộc request họ đã phát hành.

ALTER TABLE qc_ndt_request ADD COLUMN IF NOT EXISTS issued_to_user_id BIGINT REFERENCES app_user(id);
UPDATE qc_ndt_request SET issued_to_user_id = created_by WHERE issued_to_user_id IS NULL;
CREATE INDEX IF NOT EXISTS idx_qc_ndt_request_issued_to
    ON qc_ndt_request (project_id, issued_to_user_id) WHERE issued_to_user_id IS NOT NULL;
