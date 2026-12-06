-- 0040 - WPS register: trường nhà thầu phụ, index theo dự án và quyền sửa cho QC.
--
-- Danh sách WPS là sổ kiểm soát theo dự án:
--   WPS | Rev | Process | Discipline | Subcontractor | Status | Files | Remark
-- Sáu cột đọc từ bảng có sẵn từ 0001; chỉ `subcontractor` là trường mới.
-- Không thêm bảng nào: wps_document / wps_revision / wps_file đã đủ.

ALTER TABLE wps_document ADD COLUMN IF NOT EXISTS subcontractor TEXT;

-- Mọi màn WPS lọc theo dự án; trước đây wps_document chỉ có unique index
-- toàn cục trên wps_no và không có index theo project_id.
CREATE INDEX IF NOT EXISTS idx_wps_document_project
    ON wps_document (project_id) WHERE deleted_at IS NULL;

-- QC được xem, sửa và duyệt WPS. Quyền duyệt dùng `quality.approve` đã có sẵn;
-- dòng này bổ sung quyền sửa còn thiếu cho vai trò QC.
INSERT INTO app_role_permission (role_id, permission_key)
SELECT r.id, 'wps.edit'
FROM app_role r
WHERE r.key = 'qc'
  AND NOT EXISTS (
      SELECT 1 FROM app_role_permission rp
      WHERE rp.role_id = r.id AND rp.permission_key = 'wps.edit'
  );
