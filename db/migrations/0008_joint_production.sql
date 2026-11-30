-- ============================================================================
--  WMS — migration 0008: joint_stage_event — pipeline sản xuất theo mối hàn
--  Hệ thống quản lý dự án hàn
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Sổ weld map (0001) là hồ sơ TRA CỨU append-only — nó ghi KHÁCH HÀNG yêu cầu
--  mối hàn gì, nhưng không ghi được xưởng đã làm gì. Công đoạn gia công
--  Cutting → Dimension → FitUp → Welding → Visual → NDT cần một nơi ghi kết quả
--  từng bước, gắn vào MỐI HÀN chứ không gắn vào dòng weld_map_row: dòng weld map
--  là theo batch (import lại = dòng mới), còn một mối hàn sống qua mọi lần import.
--
--  ĐỊNH DANH THEO NATURAL KEY (weld_map_drawing_no + joint_no), KHÔNG theo id:
--  weld_map_row unique theo (weld_map_drawing_no, joint_no, batch_id) — cùng một
--  mối hàn có id khác nhau ở các batch. Nếu gắn stage theo weld_map_row.id thì
--  lần import sau mọi liên kết đứt. Cột là CITEXT như hai cột kia của weld_map_row
--  (0001 đã bật extension citext), nên "weld map 01" và "WELD MAP 01" là một mối
--  hàn — cùng luật với WeldMapIdentity (trim + không phân biệt hoa thường).
--
--  MÔ HÌNH A — APPEND-ONLY (api-contract §1.2):
--  Không `version`, không `deleted_at`, không bao giờ 409. Mỗi dòng là MỘT lần
--  kết quả bước được ghi; sửa kết quả = ghi thêm dòng đúng (kèm người ghi và
--  thời điểm). Hai lý do:
--  - Hàn sai phải sửa, sửa phải ghi lại: một mối hàn NDT hỏng, sửa, thi lại ĐẠT
--    là HAI sự kiện — xoá dòng hỏng là xoá bằng chứng hồ sơ chất lượng.
--  - Desktop offline xếp hàng gửi lại (Wave 2S): ghi append-only replay bao nhiêu
--    lần cũng sinh đúng MỘT dòng (Idempotency-Key), không thể đụng 409 như ghi
--  theo version.
--  Trạng thái hiện tại của pipeline KHÔNG lưu ở đây — server SUY DẪN từ các sự
--  kiện bằng luật thuần JointStageRules (WMS.Domain.Production): bước hiện tại =
--  bước đầu tiên chưa đạt. Lưu trạng thái là giữ hai sự thật (sự kiện + trạng
--  thái) phải tự đồng bộ với nhau mãi mãi.
--
--  QUY TẮC (giữ đúng quy ước của 0001..0007):
--  - KHÔNG có BEGIN;/COMMIT;. Runner tự bọc transaction quanh mỗi file.
--  - IF NOT EXISTS ở mọi CREATE ⇒ chạy lại được nhiều lần.
--  - Không đụng file migration đã áp; file này là hồ sơ mới.
-- ============================================================================

CREATE TABLE IF NOT EXISTS joint_stage_event (
    id                  BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id          BIGINT NOT NULL REFERENCES project(id),
    weld_map_drawing_no CITEXT NOT NULL,
    joint_no            CITEXT NOT NULL,
    -- Danh mục bước là CODE (JointStages trong WMS.Domain.Production); CHECK này
    -- chỉ là rào cuối cùng tại đáy dữ liệu. Thêm bước = thêm migration mới.
    stage               TEXT NOT NULL CHECK (stage IN ('Cutting','Dimension','FitUp','Welding','Visual','NDT')),
    status              TEXT NOT NULL CHECK (status IN ('Passed','Failed')),
    -- Ngày CÔNG VIỆC diễn ra — không phải ngày ghi. Xưởng ghi sổ buổi tối cho
    -- việc làm ban ngày, nên event_date được phép khác created_at.
    event_date          DATE NOT NULL,
    -- Thợ thực hiện bước (bước Welding chủ yếu). NULL được phép: bước kiểm tra
    -- (Dimension/Visual/NDT) có thể do kiểm tra viên ghi mà không gắn thợ hàn.
    welder_id           BIGINT REFERENCES welder(id),
    notes               TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by          BIGINT REFERENCES app_user(id)
);

-- Change feed (GET /api/v1/changes): bảng append-only không có updated_at nên
-- mốc là created_at — cùng mẫu 0007 đã làm cho weld_map_row. project_id đứng
-- đầu vì mọi client đều hỏi theo một dự án.
CREATE INDEX IF NOT EXISTS idx_joint_stage_event_project_created
    ON joint_stage_event (project_id, created_at, id);

-- Lịch sử của MỘT mối hàn (dialog lịch sử, suy dẫn trạng thái khi ghi mới):
-- tra theo đúng cặp định danh, id đứng cuối để "mới nhất" là dòng id lớn nhất.
CREATE INDEX IF NOT EXISTS idx_joint_stage_event_joint
    ON joint_stage_event (project_id, weld_map_drawing_no, joint_no, id);

-- ============================================================================
--  GÁN QUYỀN MỚI CHO CÁC VAI TRÒ SEED (0006) — production.view / production.edit
--
--  Catalogue quyền là CODE (ProjectPermissions); bảng app_role_permission chỉ là
--  BẢN GÁN. Hai key mới vào catalogue thì các vai trò có sẵn phải được GÁN đúng
--  tinh thần 0006 đã chia, nếu không mọi thành viên hiện có của vai trò seed
--  đều mất quyền dùng tính năng mới cho tới khi Admin gán tay từng vai trò.
--  Phân chia theo đúng tinh thần 0006:
--  - project-manager: cả hai (toàn bộ catalogue).
--  - engineer:        cả hai (người điều phối gia công, ghi kết quả bước).
--  - qc:              cả hai (kiểm tra ngoại quan/NDT là nghề của QC).
--  - welder:          xem (thợ hàn cần biết mối hàn mình đang ở bước nào).
--  - viewer:          xem.
--  - operator-legacy: cả hai (mọi công việc ngày thường).
--  Chạy lại vô hại: WHERE NOT EXISTS như 0006 đã làm.
-- ============================================================================

INSERT INTO app_role_permission (role_id, permission_key)
SELECT r.id, p.permission_key
FROM (VALUES
    ('project-manager', 'production.view'), ('project-manager', 'production.edit'),
    ('engineer', 'production.view'), ('engineer', 'production.edit'),
    ('qc', 'production.view'), ('qc', 'production.edit'),
    ('welder', 'production.view'),
    ('viewer', 'production.view'),
    ('operator-legacy', 'production.view'), ('operator-legacy', 'production.edit')
) AS p(role_key, permission_key)
JOIN app_role r ON r.key = p.role_key
WHERE NOT EXISTS (
    SELECT 1 FROM app_role_permission rp
    WHERE rp.role_id = r.id AND rp.permission_key = p.permission_key
);
