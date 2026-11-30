-- ============================================================================
--  WMS — migration 0006: vai trò theo TỪNG DỰ ÁN
--  Hệ thống quản lý dự án hàn — phân quyền chi tiết theo dự án
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  0002 trả lời "người này được thấy dự án nào" bằng project_access — một dòng
--  = một quyền thấy, và MỌI người được thấy đều làm được mọi việc như nhau.
--  Thực tế phòng làm việc cần điều tinh hơn: cùng một người, ở dự án A là
--  Trưởng dự án (làm được mọi việc), sang dự án B chỉ là Người xem. Quyền phải
--  gắn với CẶP (người, dự án), không gắn với người.
--
--  BA BẢNG:
--  - app_role            : vai trò có tên ("Kỹ sư", "QC", …) — gói quyền.
--  - app_role_permission : các quyền lẻ của vai trò, đúng catalogue trong code
--                          (WMS.Domain.Security.ProjectPermissions). Key lạ bị
--                          bỏ qua khi kiểm tra — bảng không phải nguồn thật của
--                          catalogue, chỉ là bản gán.
--  - project_member      : người này, ở dự án này, giữ vai trò này. Thay cho
--                          project_access (đọc đã chuyển sang bảng này; dòng cũ
--                          bên dưới được tự chuyển đổi, không ai mất quyền).
--
--  QUY TẮC (giữ đúng quy ước của 0001/0002):
--  - KHÔNG có BEGIN;/COMMIT;. Runner tự bọc transaction quanh mỗi file.
--  - IF NOT EXISTS ở mọi CREATE TABLE/CREATE INDEX ⇒ chạy lại được nhiều lần.
--  - Seed và chuyển dữ liệu đều WHERE NOT EXISTS ⇒ idempotent.
--  - FK thật, thứ tự tạo tôn trọng FK. Bảng này là HẠ TẦN PHÂN QUYỀN: không
--    thuộc mô hình A/B của api-contract §1.2, không xoá mềm, không sinh 409.
-- ============================================================================


-- ============================================================================
--  app_role — MỘT VAI TRÒ = MỘT GÓI QUYỀN CÓ TÊN
-- ============================================================================

-- `key` là định danh ổn định để CODE tra cứu (seed quyền, gán vai trò "người
-- tạo dự án thành Trưởng dự án") — không bao giờ hiện cho người dùng; `name`
-- mới là tên hiện trên màn hình. Cả hai đều UNIQUE.
-- `is_system`: vai trò seed không được xoá (chỉ được sửa quyền) — bộ vai trò
-- mẫu là chỗ dựa của mọi hướng dẫn sử dụng.
CREATE TABLE IF NOT EXISTS app_role (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    key         TEXT NOT NULL UNIQUE,
    name        citext NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    is_system   BOOLEAN NOT NULL DEFAULT FALSE,
    is_active   BOOLEAN NOT NULL DEFAULT TRUE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id),
    version     INTEGER NOT NULL DEFAULT 1
);


-- ============================================================================
--  app_role_permission — QUYỀN LẺ CỦA VAI TRÒ
-- ============================================================================

-- KHÔNG có `id`: cặp (role, permission) BẢN CHẤT của quan hệ — gán lại là
-- INSERT/DELETE, không phải UPDATE dòng thứ hai.
-- ON DELETE CASCADE: xoá vai trò = xoá gán quyền của nó, không rác.
CREATE TABLE IF NOT EXISTS app_role_permission (
    role_id        BIGINT NOT NULL REFERENCES app_role(id) ON DELETE CASCADE,
    permission_key TEXT NOT NULL,
    PRIMARY KEY (role_id, permission_key)
);

-- "Vai trò này có những quyền gì" — panel dựng form checkbox theo nhóm qua đây.
CREATE INDEX IF NOT EXISTS idx_app_role_permission_role
    ON app_role_permission (role_id);


-- ============================================================================
--  project_member — NGƯỜI NÀY, Ở DỰ ÁN NÀY, GIỮ VAI TRÒ NÀY
-- ============================================================================

-- Không có dòng ở đây = KHÔNG thấy dự án (kế thừa đúng nghĩa project_access —
-- luật cũ SessionRules.CanAccessProject giữ nguyên ý, chỉ đổi nguồn dữ liệu).
-- `org_id` lặp theo user/project để lọc theo tổ chức cho nhanh, như 0002 đã làm.
-- `version` là bộ đếm sửa đổi của bản ghi, không phải cơ chế 409 của mô hình B.
CREATE TABLE IF NOT EXISTS project_member (
    org_id     BIGINT NOT NULL REFERENCES org(id),
    user_id    BIGINT NOT NULL REFERENCES app_user(id),
    project_id BIGINT NOT NULL REFERENCES project(id),
    role_id    BIGINT NOT NULL REFERENCES app_role(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1,
    CONSTRAINT pk_project_member PRIMARY KEY (user_id, project_id)
);

-- Truy vấn ngược: "ai đang ở trong dự án này" — trang Thành viên của panel.
CREATE INDEX IF NOT EXISTS idx_project_member_project ON project_member (project_id);
-- "Vai trò nào đang được dùng" — chặn xoá vai trò đang có người giữ.
CREATE INDEX IF NOT EXISTS idx_project_member_role ON project_member (role_id);


-- ============================================================================
--  SEED — BỘ VAI TRÒ MẪU CHO CÔNG VIỆC HÀN
-- ============================================================================

-- Catalogue quyền là CODE (WMS.Domain.Security.ProjectPermissions) — seed dưới
-- đây chỉ là BẢN GÁN của 6 vai trò mẫu. Panel cho phép tạo/sửa vai trò mới;
-- sửa một vai trò hệ thống được (quyền thay đổi theo nhu cầu), xoá thì không.
--
-- 6 vai trò, theo đúng bộ đã chốt:
--   project-manager  Trưởng dự án  — toàn quyền trong dự án.
--   engineer         Kỹ sư         — sửa dữ liệu, WPS, nhập weld map.
--   qc               QC            — NDE, phê duyệt chất lượng.
--   welder           Thợ hàn       — xem + ghi kết quả hàn.
--   viewer           Người xem     — chỉ đọc.
--   operator-legacy  Thao tác viên — vai trò chuyển đổi từ project_access cũ,
--                                    đúng quyền một Operator có hôm nay.

INSERT INTO app_role (key, name, description, is_system)
SELECT v.key, v.name, v.description, TRUE
FROM (VALUES
    ('project-manager', 'Trưởng dự án',  'Toàn quyền trong dự án: dữ liệu, bản vẽ, weld map, vật tư, WPS, phê duyệt.'),
    ('engineer',        'Kỹ sư',         'Sửa dữ liệu kỹ thuật, WPS, nhập weld map; không sửa cấu hình dự án.'),
    ('qc',              'QC',            'Chất lượng: NDE, phê duyệt; xem mọi dữ liệu kỹ thuật.'),
    ('welder',          'Thợ hàn',       'Xem bản vẽ và ghi kết quả hàn vào weld map.'),
    ('viewer',          'Người xem',     'Chỉ đọc, không ghi gì cả.'),
    ('operator-legacy', 'Thao tác viên', 'Vai trò chuyển đổi từ quyền truy cập cũ — đúng quyền Operator trước đây.')
) AS v(key, name, description)
WHERE NOT EXISTS (SELECT 1 FROM app_role r WHERE r.key = v.key);


-- Quyền của từng vai trò. Mỗi dòng là một cặp (vai trò, key trong catalogue);
-- INSERT chỉ chạy cho cặp chưa có ⇒ seed lại nhiều lần vô hại.
INSERT INTO app_role_permission (role_id, permission_key)
SELECT r.id, p.permission_key
FROM (VALUES
    -- Trưởng dự án: toàn bộ catalogue (danh sách đầy đủ, kể cả key reserved
    -- chưa có endpoint — catalogue là một, chừa key là chừa chỗ).
    ('project-manager', 'project.view'), ('project-manager', 'project.edit'),
    ('project-manager', 'drawing.view'), ('project-manager', 'drawing.edit'),
    ('project-manager', 'material.view'), ('project-manager', 'material.edit'),
    ('project-manager', 'weldmap.view'), ('project-manager', 'weldmap.edit'), ('project-manager', 'weldmap.import'),
    ('project-manager', 'quality.view'), ('project-manager', 'quality.edit'), ('project-manager', 'quality.approve'),
    ('project-manager', 'wps.view'), ('project-manager', 'wps.edit'),
    ('project-manager', 'people.view'), ('project-manager', 'people.edit'),
    ('project-manager', 'task.view'), ('project-manager', 'task.edit'),
    ('project-manager', 'export.run'),
    -- Kỹ sư: kỹ thuật, không cấu hình dự án, không phê duyệt, không nhân sự.
    ('engineer', 'project.view'),
    ('engineer', 'drawing.view'), ('engineer', 'drawing.edit'),
    ('engineer', 'material.view'), ('engineer', 'material.edit'),
    ('engineer', 'weldmap.view'), ('engineer', 'weldmap.edit'), ('engineer', 'weldmap.import'),
    ('engineer', 'quality.view'), ('engineer', 'quality.edit'),
    ('engineer', 'wps.view'), ('engineer', 'wps.edit'),
    ('engineer', 'task.view'), ('engineer', 'task.edit'),
    ('engineer', 'export.run'),
    -- QC: chất lượng là nghề — xem mọi thứ, ghi NDE, phê duyệt.
    ('qc', 'project.view'),
    ('qc', 'drawing.view'), ('qc', 'material.view'), ('qc', 'weldmap.view'),
    ('qc', 'quality.view'), ('qc', 'quality.edit'), ('qc', 'quality.approve'),
    ('qc', 'wps.view'), ('qc', 'task.view'), ('qc', 'export.run'),
    -- Thợ hàn: xem bản vẽ, ghi kết quả hàn.
    ('welder', 'project.view'),
    ('welder', 'drawing.view'), ('welder', 'weldmap.view'), ('welder', 'weldmap.edit'),
    ('welder', 'task.view'),
    -- Người xem: đọc thôi.
    ('viewer', 'project.view'),
    ('viewer', 'drawing.view'), ('viewer', 'material.view'), ('viewer', 'weldmap.view'),
    ('viewer', 'quality.view'), ('viewer', 'wps.view'), ('viewer', 'people.view'), ('viewer', 'task.view'),
    -- Thao tác viên (cũ): đúng những gì một Operator làm được hôm nay — mọi công
    -- việc ngày thường, không cấu hình dự án (project.edit là việc của Admin),
    -- không phê duyệt (chưa từng có), không sửa nhân sự.
    ('operator-legacy', 'project.view'),
    ('operator-legacy', 'drawing.view'), ('operator-legacy', 'drawing.edit'),
    ('operator-legacy', 'material.view'), ('operator-legacy', 'material.edit'),
    ('operator-legacy', 'weldmap.view'), ('operator-legacy', 'weldmap.edit'), ('operator-legacy', 'weldmap.import'),
    ('operator-legacy', 'quality.view'), ('operator-legacy', 'quality.edit'),
    ('operator-legacy', 'wps.view'), ('operator-legacy', 'wps.edit'),
    ('operator-legacy', 'task.view'), ('operator-legacy', 'task.edit'),
    ('operator-legacy', 'export.run')
) AS p(role_key, permission_key)
JOIN app_role r ON r.key = p.role_key
WHERE NOT EXISTS (
    SELECT 1 FROM app_role_permission rp
    WHERE rp.role_id = r.id AND rp.permission_key = p.permission_key
);


-- ============================================================================
--  CHUYỂN DỮ LIỆU — project_access ⇒ project_member
-- ============================================================================

-- Không ai được MẤT quyền sau migration: mỗi dòng project_access cũ thành một
-- thành viên giữ vai trò operator-legacy (đúng quyền một Operator có trước
-- đây). Dòng nào đã có thành viên rồi thì bỏ qua ⇒ chạy lại vô hại. Bảng
-- project_access KHÔNG bị xoá: nó thành bảng chết, giữ lại để tham chiếu
-- lịch sử; mọi đường đọc/ghi mới đã trỏ về project_member.
INSERT INTO project_member (org_id, user_id, project_id, role_id, created_at, created_by)
SELECT pa.org_id, pa.user_id, pa.project_id, r.id, COALESCE(pa.created_at, now()), pa.created_by
FROM project_access pa
JOIN app_role r ON r.key = 'operator-legacy'
WHERE NOT EXISTS (
    SELECT 1 FROM project_member pm
    WHERE pm.user_id = pa.user_id AND pm.project_id = pa.project_id
);
