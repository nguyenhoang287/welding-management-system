-- 0039 — Đồng bộ danh mục joint + yêu cầu NDT số từ weld map, ở tầng DB.
-- 0026 backfill `joint` và 0027 backfill `joint_ndt_requirement` tại thời điểm
-- chạy; các lô weld map import SAU đó (hoặc UPDATE phần trăm qua Data Control)
-- không được phản chiếu, nên read model (Status/Error, NDT request) có thể lệch
-- với dòng thiết kế mới nhất. Trigger dưới đây giữ hai bảng dẫn xuất đồng bộ với
-- MỌI writer — kể cả fixture test chèn thẳng SQL — để "một nguồn số" là bất biến
-- của database chứ không phải lời hứa của từng service.
--
-- Không có bảng mới: `joint`/`joint_ndt_requirement` đã có từ 0026/0027.

-- Quy tắc chuẩn hoá dùng chung: '1' của file khách nghĩa là 100%, ô mơ hồ giữ
-- raw + needs_review và KHÔNG ghi percent (không đoán).
CREATE OR REPLACE FUNCTION wms_sync_joint_ndt_requirement() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    joint_id_value BIGINT;
BEGIN
    IF NEW.project_id IS NULL OR NEW.weld_map_drawing_no IS NULL OR NEW.joint_no IS NULL THEN
        RETURN NEW;
    END IF;

    -- Joint là cha canonical của mọi hồ sơ QC; weld map mới cũng phải có cha.
    INSERT INTO joint (project_id, weld_map_drawing_no, joint_no)
    VALUES (NEW.project_id, NEW.weld_map_drawing_no, NEW.joint_no)
    ON CONFLICT (project_id, weld_map_drawing_no, joint_no) DO NOTHING;
    SELECT j.id INTO joint_id_value
    FROM joint j
    WHERE j.project_id = NEW.project_id
      AND j.weld_map_drawing_no = NEW.weld_map_drawing_no
      AND j.joint_no = NEW.joint_no;
    IF joint_id_value IS NULL THEN
        RETURN NEW;
    END IF;

    INSERT INTO joint_ndt_requirement
           (project_id, joint_id, method, percent, raw_text, needs_review,
            created_by, updated_by)
    SELECT NEW.project_id, joint_id_value, v.method, v.percent, v.raw, v.needs_review,
           COALESCE(NEW.updated_by, NEW.created_by), COALESCE(NEW.updated_by, NEW.created_by)
    FROM LATERAL (
        SELECT r.method, r.raw,
               CASE
                   WHEN r.raw IS NULL OR btrim(r.raw) = '' THEN false
                   WHEN btrim(r.raw) = '0' THEN false
                   WHEN btrim(r.raw) = '1' THEN false
                   WHEN btrim(r.raw) ~ '^[0-9]+$'
                        AND btrim(r.raw)::numeric BETWEEN 2 AND 100 THEN
                        btrim(r.raw)::numeric < 100
                        AND NULLIF(btrim(NEW.length_ndt), '') IS NOT NULL
                        AND NULLIF(btrim(NEW.length_weld), '') IS NOT NULL
                        AND btrim(NEW.length_ndt) = btrim(NEW.length_weld)
                   ELSE true
               END AS needs_review,
               -- '1' = 100%: quy ước của file khách, không phải 1%.
               CASE
                   WHEN r.raw IS NULL OR btrim(r.raw) = '' THEN 0
                   WHEN btrim(r.raw) = '0' THEN 0
                   WHEN btrim(r.raw) = '1' THEN 100
                   WHEN btrim(r.raw) ~ '^[0-9]+$'
                        AND btrim(r.raw)::numeric BETWEEN 2 AND 100 THEN btrim(r.raw)::numeric
                   ELSE NULL
               END AS percent
        FROM (VALUES
            ('LAM', NEW.utlam_percent::text),
            ('UT', NEW.ut_percent::text),
            ('PAUT', NEW.paut_percent::text),
            ('RT', NEW.rt_percent::text),
            ('MT', NEW.mt_percent::text),
            ('PT', NEW.pt_percent::text),
            ('PWHT', NEW.pwht_percent::text)
        ) AS r(method, raw)
    ) v
    ON CONFLICT (joint_id, method) DO UPDATE
    SET percent      = EXCLUDED.percent,
        raw_text     = EXCLUDED.raw_text,
        needs_review = EXCLUDED.needs_review,
        updated_at   = now(),
        updated_by   = EXCLUDED.updated_by;

    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS trg_wms_sync_joint_ndt_requirement ON weld_map_row;
CREATE TRIGGER trg_wms_sync_joint_ndt_requirement
    AFTER INSERT OR UPDATE OF utlam_percent, ut_percent, paut_percent, rt_percent,
                              mt_percent, pt_percent, pwht_percent, length_ndt, length_weld
    ON weld_map_row
    FOR EACH ROW EXECUTE FUNCTION wms_sync_joint_ndt_requirement();

-- 1) Mọi joint trong weld map đều có dòng cha `joint`.
INSERT INTO joint (project_id, weld_map_drawing_no, joint_no)
SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
       project_id, weld_map_drawing_no, joint_no
FROM weld_map_row
WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC
ON CONFLICT (project_id, weld_map_drawing_no, joint_no) DO NOTHING;

-- 2) Đưa hình chiếu số về đúng dòng weld map mới nhất. Dòng đã needs_review
-- KHÔNG bị ghi đè: đó là queue chờ người sửa ô nguồn, re-derive không được
-- biến một câu hỏi chưa trả lời thành câu trả lời.
WITH latest AS (
    SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
           project_id, weld_map_drawing_no, joint_no,
           utlam_percent, ut_percent, paut_percent, rt_percent, mt_percent,
           pt_percent, pwht_percent, length_ndt, length_weld, created_by, updated_by
    FROM weld_map_row
    WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
    ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC
)
INSERT INTO joint_ndt_requirement
       (project_id, joint_id, method, percent, raw_text, needs_review, created_by, updated_by)
SELECT m.project_id, j.id, r.method,
       CASE
           WHEN r.raw IS NULL OR btrim(r.raw) = '' THEN 0
           WHEN btrim(r.raw) = '0' THEN 0
           WHEN btrim(r.raw) = '1' THEN 100
           WHEN btrim(r.raw) ~ '^[0-9]+$'
                AND btrim(r.raw)::numeric BETWEEN 2 AND 100 THEN btrim(r.raw)::numeric
           ELSE NULL
       END AS percent,
       r.raw,
       CASE
           WHEN r.raw IS NULL OR btrim(r.raw) = '' THEN false
           WHEN btrim(r.raw) = '0' THEN false
           WHEN btrim(r.raw) = '1' THEN false
           WHEN btrim(r.raw) ~ '^[0-9]+$'
                AND btrim(r.raw)::numeric BETWEEN 2 AND 100 THEN
                btrim(r.raw)::numeric < 100
                AND NULLIF(btrim(m.length_ndt), '') IS NOT NULL
                AND NULLIF(btrim(m.length_weld), '') IS NOT NULL
                AND btrim(m.length_ndt) = btrim(m.length_weld)
           ELSE true
       END AS needs_review,
       COALESCE(m.updated_by, m.created_by),
       COALESCE(m.updated_by, m.created_by)
FROM latest m
JOIN joint j
  ON j.project_id = m.project_id
 AND j.weld_map_drawing_no = m.weld_map_drawing_no
 AND j.joint_no = m.joint_no
CROSS JOIN LATERAL (
    SELECT 'LAM'::text AS method, m.utlam_percent::text AS raw
    UNION ALL SELECT 'UT', m.ut_percent::text
    UNION ALL SELECT 'PAUT', m.paut_percent::text
    UNION ALL SELECT 'RT', m.rt_percent::text
    UNION ALL SELECT 'MT', m.mt_percent::text
    UNION ALL SELECT 'PT', m.pt_percent::text
    UNION ALL SELECT 'PWHT', m.pwht_percent::text
) r
ON CONFLICT (joint_id, method) DO UPDATE
SET percent      = EXCLUDED.percent,
    raw_text     = EXCLUDED.raw_text,
    needs_review = EXCLUDED.needs_review,
    updated_at   = now(),
    updated_by   = EXCLUDED.updated_by
WHERE joint_ndt_requirement.needs_review = false;
