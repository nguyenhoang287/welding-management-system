-- ============================================================================
--  WMS — migration 0023: bàn giao hai phe cho pipeline mối hàn
--  Hệ thống quản lý dự án hàn
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Pipeline cũ chỉ có MỘT người ghi: ai có production.edit thì ghi thẳng
--  Passed/Failed ở bước hiện tại. Như vậy "QC nghiệm thu" chỉ là một cái tên
--  quyền, không phải một sự kiện. Từ đây tách làm hai nửa:
--
--      Construction --Submit--> (chờ QC) --QC Passed/Failed--> bước kế
--
--  Ba thay đổi, không thêm bảng:
--  1. status nhận thêm 'Submitted' — fact bàn giao của Construction.
--  2. stage nhận thêm 'DimensionAfterWelding' — lần đo kích thước SAU NDT.
--     Mã cũ 'Dimension' giữ nguyên (dữ liệu và file Excel đang dùng nó);
--     nhãn hiển thị "Dim Before Welding" là chuyện của code, không phải DB.
--  3. Gán hai quyền mới cho vai trò seed. production.edit thành reserved
--     trong catalogue CODE (wms-core), nên các dòng gán cũ không còn hiệu lực
--     dù vẫn nằm trong bảng — không xoá lịch sử gán quyền.
--
--  QUY TẮC: KHÔNG BEGIN/COMMIT (runner tự bọc); IF EXISTS ở DROP;
--  INSERT có guard NOT EXISTS; file đã chạy là hồ sơ lịch sử.
-- ============================================================================

ALTER TABLE joint_stage_event
    DROP CONSTRAINT IF EXISTS joint_stage_event_status_check;
ALTER TABLE joint_stage_event
    ADD CONSTRAINT joint_stage_event_status_check
    CHECK (status IN ('Submitted', 'Passed', 'Failed'));

ALTER TABLE joint_stage_event
    DROP CONSTRAINT IF EXISTS joint_stage_event_stage_check;
ALTER TABLE joint_stage_event
    ADD CONSTRAINT joint_stage_event_stage_check
    CHECK (stage IN ('Cutting', 'Dimension', 'FitUp', 'Welding', 'Visual', 'NDT',
                     'DimensionAfterWelding'));

-- Hai nửa của bàn giao. project-manager giữ cả hai; engineer/operator-legacy
-- gửi bước; qc chấm. Không vai trò nào tự chấm việc mình gửi ở cùng một bước
-- vì quyền đã tách — đây là lý do phải là hai tài khoản/role khác nhau.
INSERT INTO app_role_permission (role_id, permission_key)
SELECT r.id, p.permission_key
FROM (VALUES
    ('project-manager', 'production.submit'),
    ('project-manager', 'production.judge'),
    ('engineer',        'production.submit'),
    ('qc',              'production.judge'),
    ('operator-legacy', 'production.submit')
) AS p(role_key, permission_key)
JOIN app_role r ON r.key = p.role_key
WHERE NOT EXISTS (
    SELECT 1 FROM app_role_permission rp
    WHERE rp.role_id = r.id AND rp.permission_key = p.permission_key
);
