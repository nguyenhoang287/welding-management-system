-- 0027 — Yêu cầu NDT dạng số, thay cho các cột phần trăm TEXT.
-- Giữ cột TEXT trên weld_map_row làm raw để truy vết file khách. Bảng này là
-- nguồn số duy nhất; "1" của file cũ nghĩa là 100%, không phải 1%.

CREATE TABLE IF NOT EXISTS joint_ndt_requirement (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id   BIGINT NOT NULL REFERENCES project(id),
    joint_id     BIGINT NOT NULL REFERENCES joint(id),
    method       TEXT NOT NULL CHECK (method IN ('LAM','UT','PAUT','RT','MT','PT','PWHT')),
    percent      NUMERIC(6,2) CHECK (percent IS NULL OR (percent >= 0 AND percent <= 100)),
    raw_text     TEXT,
    needs_review BOOLEAN NOT NULL DEFAULT false,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by   BIGINT REFERENCES app_user(id),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by   BIGINT REFERENCES app_user(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_joint_ndt_requirement
    ON joint_ndt_requirement (joint_id, method);
CREATE INDEX IF NOT EXISTS idx_joint_ndt_requirement_project
    ON joint_ndt_requirement (project_id, needs_review, joint_id);

INSERT INTO joint_ndt_requirement (project_id, joint_id, method, percent, raw_text, needs_review)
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
       END AS needs_review
FROM (
    SELECT DISTINCT ON (project_id, weld_map_drawing_no, joint_no)
           project_id, weld_map_drawing_no, joint_no,
           utlam_percent, ut_percent, paut_percent, rt_percent, mt_percent, pt_percent,
           pwht_percent, length_ndt, length_weld
    FROM weld_map_row
    WHERE weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL
    ORDER BY project_id, weld_map_drawing_no, joint_no, id DESC
) m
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
ON CONFLICT (joint_id, method) DO NOTHING;
