-- 0041 - WPS file: xoá mềm thay vì xoá cứng.
--
-- 0040 đã chạy nên không sửa lại; đây là thay đổi riêng.
-- Audit của dự án chỉ nhận "trước + sau" hoặc "tạo"; một dòng biến mất
-- hoàn toàn không phải trạng thái nào nó mô tả được. File WPS vì vậy giữ
-- dòng đã xoá, và unique index của PDF chính phải bỏ qua các dòng đó.

ALTER TABLE wps_file ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMPTZ;
ALTER TABLE wps_file ADD COLUMN IF NOT EXISTS deleted_by BIGINT REFERENCES app_user(id);
ALTER TABLE wps_file ADD COLUMN IF NOT EXISTS version INTEGER NOT NULL DEFAULT 1;

-- Một revision chỉ có MỘT PDF chính còn sống; bản đã xoá mềm không chặn.
DROP INDEX IF EXISTS idx_wps_file_primary;
CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_file_primary
    ON wps_file (wps_revision_id) WHERE kind = 'PrimaryPdf' AND deleted_at IS NULL;
