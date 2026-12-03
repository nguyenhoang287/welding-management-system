-- ============================================================================
--  WMS — migration 0025: QC Data Control — cột weld map, MT (AG), report document
--  Hệ thống quản lý dự án hàn
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Màn Data Control (QC Data Control) cần đủ 104 cột như file Excel của khách.
--  Phần lớn cột đã có trong weld_map_row / qc_inspection / qc_inspection_result;
--  migration này bổ sung đúng những gì còn thiếu, không dựng bảng summary thứ hai:
--  1. weld_map_row: Location, Weld Position, Drawing Location, %PWHT, Size,
--     LengthNDT, LamThickness, Consumable Lot, IsSubContractor, Deck/SubDeck
--     và version cho optimistic concurrency khi Data Control sửa inline.
--  2. MT (AG) = MT After Gouging là một method QC riêng, không thay thế MT;
--     thêm vào hai CHECK của bảng QC và catalogue CODE.
--  3. report_document + report_document_joint cho Traceability / Summary /
--     IRN / Hardness: một báo cáo có thể phủ nhiều joint (file mẫu dùng cùng
--     số WS-0001 cho 6 joint), nên không nhét số báo cáo vào từng dòng.
--
--  QUY TẮC: KHÔNG BEGIN/COMMIT; IF NOT EXISTS; file đã chạy là hồ sơ lịch sử.
-- ============================================================================

ALTER TABLE weld_map_row
    ADD COLUMN IF NOT EXISTS weld_location        TEXT,
    ADD COLUMN IF NOT EXISTS weld_position        TEXT,
    ADD COLUMN IF NOT EXISTS drawing_location     TEXT,
    ADD COLUMN IF NOT EXISTS pwht_percent         TEXT,
    ADD COLUMN IF NOT EXISTS size                 TEXT,
    ADD COLUMN IF NOT EXISTS length_ndt           TEXT,
    ADD COLUMN IF NOT EXISTS lam_thickness_mm     TEXT,
    ADD COLUMN IF NOT EXISTS consumable_lot_no    TEXT,
    ADD COLUMN IF NOT EXISTS is_subcontractor     TEXT,
    ADD COLUMN IF NOT EXISTS deck                 TEXT,
    ADD COLUMN IF NOT EXISTS sub_deck             TEXT,
    ADD COLUMN IF NOT EXISTS version              INTEGER NOT NULL DEFAULT 1;

-- Data Control đọc dòng mới nhất của một mối hàn theo natural key; index này
-- đúng thứ tự DISTINCT ON (drawing, joint, id DESC) của read model.
CREATE INDEX IF NOT EXISTS idx_weld_map_latest
    ON weld_map_row (project_id, weld_map_drawing_no, joint_no, id DESC);

-- MT (AG) — After Gouging. DB chỉ là rào cuối; catalogue là CODE.
ALTER TABLE qc_inspection
    DROP CONSTRAINT IF EXISTS qc_inspection_method_check;
ALTER TABLE qc_inspection
    ADD CONSTRAINT qc_inspection_method_check
    CHECK (method IN ('FitUp','VT','RT','UT','MT','PT','PMI','PWHT','PAUT','MTAG'));

ALTER TABLE qc_repair
    DROP CONSTRAINT IF EXISTS qc_repair_required_reexam_method_check;
ALTER TABLE qc_repair
    ADD CONSTRAINT qc_repair_required_reexam_method_check
    CHECK (required_reexam_method IN ('FitUp','VT','RT','UT','MT','PT','PMI','PWHT','PAUT','MTAG'));

-- Báo cáo QC cấp dự án: Traceability, Summary, IRN, Hardness, Lamination.
-- report_no unique trong (project, kind); một báo cáo gắn nhiều joint qua bảng link.
CREATE TABLE IF NOT EXISTS report_document (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    kind          TEXT NOT NULL CHECK (kind IN ('Traceability','Summary','IRN','Hardness','Lamination')),
    report_no     TEXT NOT NULL CHECK (btrim(report_no) <> ''),
    report_date   DATE,
    notes         TEXT,
    version       INTEGER NOT NULL DEFAULT 1,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by    BIGINT REFERENCES app_user(id),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by    BIGINT REFERENCES app_user(id)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_report_document_no
    ON report_document (project_id, kind, report_no);
CREATE INDEX IF NOT EXISTS idx_report_document_project
    ON report_document (project_id, kind, id DESC);

CREATE TABLE IF NOT EXISTS report_document_joint (
    id                   BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id           BIGINT NOT NULL REFERENCES project(id),
    report_id            BIGINT NOT NULL REFERENCES report_document(id) ON DELETE CASCADE,
    weld_map_drawing_no  CITEXT NOT NULL,
    joint_no             CITEXT NOT NULL,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by           BIGINT REFERENCES app_user(id)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_report_document_joint_identity
    ON report_document_joint (report_id, weld_map_drawing_no, joint_no);
CREATE INDEX IF NOT EXISTS idx_report_document_joint_lookup
    ON report_document_joint (project_id, weld_map_drawing_no, joint_no, report_id DESC);


-- Data Control sửa cả cột weld map (Location, Weld Position, WPS, %NDT...),
-- nên vai trò QC phải có weldmap.edit. Các vai trò còn lại đã có từ 0006/0008.
INSERT INTO app_role_permission (role_id, permission_key)
SELECT r.id, 'weldmap.edit'
FROM app_role r
WHERE r.key = 'qc'
  AND NOT EXISTS (
      SELECT 1 FROM app_role_permission rp
      WHERE rp.role_id = r.id AND rp.permission_key = 'weldmap.edit'
  );
