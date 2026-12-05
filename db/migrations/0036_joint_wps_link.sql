-- 0036 — WPS của joint trỏ tới wps_revision, không còn text rời.
-- weld_map_row.wps_no vẫn là raw của file khách; joint giữ liên kết đã giải
-- và cờ cần rà khi không tìm thấy WPS tương ứng trong dự án.

ALTER TABLE joint ADD COLUMN IF NOT EXISTS wps_revision_id BIGINT REFERENCES wps_revision(id);
ALTER TABLE joint ADD COLUMN IF NOT EXISTS wps_no_raw TEXT;
ALTER TABLE joint ADD COLUMN IF NOT EXISTS wps_needs_review BOOLEAN NOT NULL DEFAULT false;

WITH latest AS (
    SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
           project_id, weld_map_drawing_no, joint_no, wps_no::text AS wps_no
    FROM weld_map_row
    WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
    ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC
), resolved AS (
    SELECT l.project_id, l.weld_map_drawing_no, l.joint_no, l.wps_no,
           r.id AS revision_id
    FROM latest l
    LEFT JOIN wps_document d
           ON d.project_id = l.project_id
          AND d.deleted_at IS NULL
          AND lower(btrim(d.wps_no::text)) = lower(btrim(l.wps_no))
    LEFT JOIN LATERAL (
        SELECT wr.id
        FROM wps_revision wr
        WHERE wr.wps_document_id = d.id AND wr.deleted_at IS NULL
        ORDER BY wr.id DESC
        LIMIT 1
    ) r ON true
)
UPDATE joint j
SET wps_no_raw = res.wps_no,
    wps_revision_id = res.revision_id,
    wps_needs_review = (
        res.wps_no IS NOT NULL AND btrim(res.wps_no) <> '' AND res.revision_id IS NULL
    )
FROM resolved res
WHERE j.project_id = res.project_id
  AND j.weld_map_drawing_no = res.weld_map_drawing_no
  AND j.joint_no = res.joint_no;

CREATE INDEX IF NOT EXISTS idx_joint_wps_revision
    ON joint (wps_revision_id) WHERE wps_revision_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_joint_wps_review
    ON joint (project_id) WHERE wps_needs_review;

-- Joint được tự đăng ký từ weld map (0026) cũng phải giải WPS ngay lúc đó.
CREATE OR REPLACE FUNCTION wms_qc_require_joint() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_hold_event' THEN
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
        INSERT INTO joint (project_id, weld_map_drawing_no, joint_no, spool_id,
                           wps_no_raw, wps_revision_id, wps_needs_review)
        SELECT m.project_id, m.weld_map_drawing_no, m.joint_no, s.id,
               m.wps_no, r.id,
               (m.wps_no IS NOT NULL AND btrim(m.wps_no) <> '' AND r.id IS NULL)
        FROM (
            SELECT project_id, weld_map_drawing_no, joint_no,
                   COALESCE(NULLIF(extra_json->>'SpoolCode', ''), piece_mark_no::text) AS spool_code,
                   wps_no::text AS wps_no
            FROM weld_map_row
            WHERE project_id = NEW.project_id
              AND weld_map_drawing_no = NEW.weld_map_drawing_no
              AND joint_no = NEW.joint_no
            ORDER BY id DESC LIMIT 1
        ) m
        LEFT JOIN spool s ON s.project_id = m.project_id AND s.code = m.spool_code::citext
        LEFT JOIN wps_document d
               ON d.project_id = m.project_id
              AND d.deleted_at IS NULL
              AND lower(btrim(d.wps_no::text)) = lower(btrim(m.wps_no))
        LEFT JOIN LATERAL (
            SELECT wr.id
            FROM wps_revision wr
            WHERE wr.wps_document_id = d.id AND wr.deleted_at IS NULL
            ORDER BY wr.id DESC LIMIT 1
        ) r ON true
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
