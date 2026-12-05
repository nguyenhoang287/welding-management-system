-- 0032 — Tài khoản nhà thầu NDT: ghi kết quả, không phê duyệt.
-- Nhà thầu điền báo cáo rồi chính tài khoản đó import; inspector_user_id vì
-- thế luôn có giá trị. Maker-checker của amend bắt người QC duyệt.

INSERT INTO app_role (key, name, description, is_system)
SELECT 'ndt-contractor', 'Nhà thầu NDT',
       'Nhập báo cáo kiểm tra NDT cho các request được giao; không phê duyệt.', TRUE
WHERE NOT EXISTS (SELECT 1 FROM app_role r WHERE r.key = 'ndt-contractor');

INSERT INTO app_role_permission (role_id, permission_key)
SELECT r.id, p.permission_key
FROM (VALUES ('ndt-contractor', 'quality.view'), ('ndt-contractor', 'quality.edit')) AS p(role_key, permission_key)
JOIN app_role r ON r.key = p.role_key
WHERE NOT EXISTS (
    SELECT 1 FROM app_role_permission rp
    WHERE rp.role_id = r.id AND rp.permission_key = p.permission_key
);
