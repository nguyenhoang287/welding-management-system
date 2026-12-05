-- 0026 — Định danh joint bền vững và spool.
-- Joint là danh mục cha duy nhất của mọi hồ sơ QC. Các bảng QC vẫn giữ natural key
-- (citext) để không phải viết lại toàn bộ query/change feed; trigger ở cuối file
-- chặn joint mồ côi mà tầng code từng chỉ kiểm tra bằng require_joint().

CREATE TABLE IF NOT EXISTS spool (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    code        CITEXT NOT NULL,
    name        TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_spool_project_code ON spool (project_id, code);
CREATE INDEX IF NOT EXISTS idx_spool_project_created ON spool (project_id, created_at, id);

CREATE TABLE IF NOT EXISTS joint (
    id                   BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id           BIGINT NOT NULL REFERENCES project(id),
    weld_map_drawing_no  CITEXT NOT NULL,
    joint_no             CITEXT NOT NULL,
    spool_id             BIGINT REFERENCES spool(id),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by           BIGINT REFERENCES app_user(id),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by           BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_joint_natural
    ON joint (project_id, weld_map_drawing_no, joint_no);
CREATE INDEX IF NOT EXISTS idx_joint_spool ON joint (spool_id) WHERE spool_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_joint_project ON joint (project_id, weld_map_drawing_no, joint_no, id);

-- Lấy dòng weld map mới nhất cho mỗi joint (cùng nguồn với qc_data::load).
INSERT INTO joint (project_id, weld_map_drawing_no, joint_no)
SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
       project_id, weld_map_drawing_no, joint_no
FROM weld_map_row
WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC;

-- Spool đến từ extra_json.SpoolCode, fallback là piece_mark_no — đúng cách
-- qc/hold.rs và qc/approval.rs đang resolve để không đổi ngữ nghĩa hold.
WITH latest AS (
    SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
           project_id, weld_map_drawing_no, joint_no,
           COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code
    FROM weld_map_row
    WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
    ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC
)
INSERT INTO spool (project_id, code)
SELECT DISTINCT project_id, spool_code::citext
FROM latest
WHERE spool_code IS NOT NULL AND btrim(spool_code) <> ''
ON CONFLICT (project_id, code) DO NOTHING;

WITH latest AS (
    SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
           project_id, weld_map_drawing_no, joint_no,
           COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code
    FROM weld_map_row
    WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
    ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC
)
UPDATE joint j
SET spool_id = s.id
FROM latest l
JOIN spool s ON s.project_id = l.project_id AND s.code = l.spool_code::citext
WHERE j.project_id = l.project_id
  AND j.weld_map_drawing_no = l.weld_map_drawing_no
  AND j.joint_no = l.joint_no;

-- Mọi bản ghi QC phải trỏ vào một joint có thật. Hold theo Spool là ngoại lệ
-- hợp lệ vì nó chưa biết joint nào cho tới lúc resolve.
CREATE OR REPLACE FUNCTION wms_qc_require_joint() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_hold_event' THEN
        -- Release events reference the Set by hold_id and deliberately carry
        -- no target coordinates; only Set events need a joint.
        IF NEW.action = 'Release' OR NEW.target_type = 'Spool' THEN
            RETURN NEW;
        END IF;
    END IF;
    IF NEW.project_id IS NULL OR NEW.weld_map_drawing_no IS NULL OR NEW.joint_no IS NULL THEN
        RAISE EXCEPTION '% phải có project/drawing/joint', TG_TABLE_NAME;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM joint j
        WHERE j.project_id = NEW.project_id
          AND j.weld_map_drawing_no = NEW.weld_map_drawing_no
          AND j.joint_no = NEW.joint_no
    ) THEN
        -- Weld map có thể được import SAU khi migration chạy. Đăng ký joint
        -- ngay tại đây để không chặn luồng hợp lệ, nhưng vẫn từ chối QC trỏ
        -- tới joint không có trong weld map (joint mồ côi).
        INSERT INTO joint (project_id, weld_map_drawing_no, joint_no, spool_id)
        SELECT m.project_id, m.weld_map_drawing_no, m.joint_no, s.id
        FROM (
            SELECT project_id, weld_map_drawing_no, joint_no,
                   COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code
            FROM weld_map_row
            WHERE project_id = NEW.project_id
              AND weld_map_drawing_no = NEW.weld_map_drawing_no
              AND joint_no = NEW.joint_no
            ORDER BY id DESC LIMIT 1
        ) m
        LEFT JOIN spool s ON s.project_id = m.project_id AND s.code = m.spool_code::citext
        ON CONFLICT (project_id, weld_map_drawing_no, joint_no) DO NOTHING;
        IF NOT EXISTS (
            SELECT 1 FROM joint j
            WHERE j.project_id = NEW.project_id
              AND j.weld_map_drawing_no = NEW.weld_map_drawing_no
              AND j.joint_no = NEW.joint_no
        ) THEN
            RAISE EXCEPTION 'Joint %/% không có trong danh mục joint của dự án',
                NEW.weld_map_drawing_no, NEW.joint_no;
        END IF;
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS trg_wms_qc_require_joint ON qc_inspection;
CREATE TRIGGER trg_wms_qc_require_joint BEFORE INSERT ON qc_inspection
    FOR EACH ROW EXECUTE FUNCTION wms_qc_require_joint();
DROP TRIGGER IF EXISTS trg_wms_qc_require_joint ON qc_inspection_result;
CREATE TRIGGER trg_wms_qc_require_joint BEFORE INSERT ON qc_inspection_result
    FOR EACH ROW EXECUTE FUNCTION wms_qc_require_joint();
DROP TRIGGER IF EXISTS trg_wms_qc_require_joint ON qc_repair;
CREATE TRIGGER trg_wms_qc_require_joint BEFORE INSERT ON qc_repair
    FOR EACH ROW EXECUTE FUNCTION wms_qc_require_joint();
DROP TRIGGER IF EXISTS trg_wms_qc_require_joint ON qc_hold_event;
CREATE TRIGGER trg_wms_qc_require_joint BEFORE INSERT ON qc_hold_event
    FOR EACH ROW EXECUTE FUNCTION wms_qc_require_joint();
DROP TRIGGER IF EXISTS trg_wms_qc_require_joint ON report_document_joint;
CREATE TRIGGER trg_wms_qc_require_joint BEFORE INSERT ON report_document_joint
    FOR EACH ROW EXECUTE FUNCTION wms_qc_require_joint();
DROP TRIGGER IF EXISTS trg_wms_qc_require_joint ON joint_stage_event;
CREATE TRIGGER trg_wms_qc_require_joint BEFORE INSERT ON joint_stage_event
    FOR EACH ROW EXECUTE FUNCTION wms_qc_require_joint();
