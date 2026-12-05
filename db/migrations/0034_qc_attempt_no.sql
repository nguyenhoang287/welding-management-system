-- 0034 — Số lượt kiểm tra (attempt) cho mỗi joint × method.
-- Trước đây "lượt mới nhất" chỉ suy ra từ id; cột này làm thứ tự hiển thị và
-- báo cáo tường minh, và chặn hai lượt trùng số trong cùng một joint/method.

ALTER TABLE qc_inspection ADD COLUMN IF NOT EXISTS attempt_no INTEGER;

-- Backfill is a one-off migration write; the append-only trigger is restored
-- below with attempt_no added to its immutable set.
DROP TRIGGER IF EXISTS trg_qc_inspection_immutable ON qc_inspection;

WITH ranked AS (
    SELECT id,
           row_number() OVER (
               PARTITION BY project_id, weld_map_drawing_no, joint_no, method
               ORDER BY request_date, id
           ) AS n
    FROM qc_inspection
)
UPDATE qc_inspection i
SET attempt_no = r.n
FROM ranked r
WHERE i.id = r.id;

ALTER TABLE qc_inspection ALTER COLUMN attempt_no SET NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS uq_qc_inspection_attempt
    ON qc_inspection (project_id, weld_map_drawing_no, joint_no, method, attempt_no);

-- Guard append-only phải coi attempt_no là bất biến (nếu không, một UPDATE
-- hợp lệ khác có thể đổi số lượt).
CREATE OR REPLACE FUNCTION wms_qc_reject_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection' THEN
        IF (OLD.result_inspection_id IS NULL
           AND NEW.result_inspection_id IS NOT NULL
           AND NEW.repair_id IS NOT DISTINCT FROM OLD.repair_id
           AND NEW.request_id IS NOT DISTINCT FROM OLD.request_id
           AND NEW.ndt_request_id IS NOT DISTINCT FROM OLD.ndt_request_id
           AND NEW.attempt_no IS NOT DISTINCT FROM OLD.attempt_no
           AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
           AND NEW.weld_map_drawing_no IS NOT DISTINCT FROM OLD.weld_map_drawing_no
           AND NEW.joint_no IS NOT DISTINCT FROM OLD.joint_no
           AND NEW.method IS NOT DISTINCT FROM OLD.method
           AND NEW.request_date IS NOT DISTINCT FROM OLD.request_date
           AND NEW.request_no IS NOT DISTINCT FROM OLD.request_no
           AND NEW.inspector IS NOT DISTINCT FROM OLD.inspector
           AND NEW.coverage_percent IS NOT DISTINCT FROM OLD.coverage_percent
           AND NEW.notes IS NOT DISTINCT FROM OLD.notes
           AND NEW.created_at IS NOT DISTINCT FROM OLD.created_at
           AND NEW.created_by IS NOT DISTINCT FROM OLD.created_by)
           OR (OLD.inspector_user_id IS NULL
               AND NEW.inspector_user_id IS NOT NULL
               AND NEW.attempt_no IS NOT DISTINCT FROM OLD.attempt_no
               AND NEW.result_inspection_id IS NOT DISTINCT FROM OLD.result_inspection_id
               AND NEW.repair_id IS NOT DISTINCT FROM OLD.repair_id
               AND NEW.ndt_request_id IS NOT DISTINCT FROM OLD.ndt_request_id
               AND NEW.request_id IS NOT DISTINCT FROM OLD.request_id
               AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
               AND NEW.weld_map_drawing_no IS NOT DISTINCT FROM OLD.weld_map_drawing_no
               AND NEW.joint_no IS NOT DISTINCT FROM OLD.joint_no
               AND NEW.method IS NOT DISTINCT FROM OLD.method
               AND NEW.request_date IS NOT DISTINCT FROM OLD.request_date
               AND NEW.request_no IS NOT DISTINCT FROM OLD.request_no
               AND NEW.inspector IS NOT DISTINCT FROM OLD.inspector
               AND NEW.coverage_percent IS NOT DISTINCT FROM OLD.coverage_percent
               AND NEW.notes IS NOT DISTINCT FROM OLD.notes
               AND NEW.created_at IS NOT DISTINCT FROM OLD.created_at
               AND NEW.created_by IS NOT DISTINCT FROM OLD.created_by) THEN
            RETURN NEW;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_inspection_result' THEN
        IF OLD.inspector_user_id IS NULL
           AND NEW.inspector_user_id IS NOT NULL
           AND NEW.inspection_id IS NOT DISTINCT FROM OLD.inspection_id
           AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
           AND NEW.weld_map_drawing_no IS NOT DISTINCT FROM OLD.weld_map_drawing_no
           AND NEW.joint_no IS NOT DISTINCT FROM OLD.joint_no
           AND NEW.inspection_date IS NOT DISTINCT FROM OLD.inspection_date
           AND NEW.report_no IS NOT DISTINCT FROM OLD.report_no
           AND NEW.acceptance_standard IS NOT DISTINCT FROM OLD.acceptance_standard
           AND NEW.acceptance_clause IS NOT DISTINCT FROM OLD.acceptance_clause
           AND NEW.result IS NOT DISTINCT FROM OLD.result
           AND NEW.inspector IS NOT DISTINCT FROM OLD.inspector
           AND NEW.notes IS NOT DISTINCT FROM OLD.notes
           AND NEW.reexamines_repair_id IS NOT DISTINCT FROM OLD.reexamines_repair_id
           AND NEW.created_at IS NOT DISTINCT FROM OLD.created_at
           AND NEW.created_by IS NOT DISTINCT FROM OLD.created_by THEN
            RETURN NEW;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        IF OLD.reexam_inspection_id IS NULL
           AND NEW.reexam_inspection_id IS NOT NULL
           AND NEW.result_id IS NOT DISTINCT FROM OLD.result_id
           AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
           AND NEW.weld_map_drawing_no IS NOT DISTINCT FROM OLD.weld_map_drawing_no
           AND NEW.joint_no IS NOT DISTINCT FROM OLD.joint_no
           AND NEW.repair_date IS NOT DISTINCT FROM OLD.repair_date
           AND NEW.welder_id IS NOT DISTINCT FROM OLD.welder_id
           AND NEW.wps_revision_id IS NOT DISTINCT FROM OLD.wps_revision_id
           AND NEW.certificate_id IS NOT DISTINCT FROM OLD.certificate_id
           AND NEW.required_reexam_method IS NOT DISTINCT FROM OLD.required_reexam_method
           AND NEW.notes IS NOT DISTINCT FROM OLD.notes
           AND NEW.created_at IS NOT DISTINCT FROM OLD.created_at
           AND NEW.created_by IS NOT DISTINCT FROM OLD.created_by THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'QC history is append-only; table % cannot be updated or deleted', TG_TABLE_NAME;
END $$;

CREATE TRIGGER trg_qc_inspection_immutable
    BEFORE DELETE OR UPDATE ON qc_inspection
    FOR EACH ROW EXECUTE FUNCTION wms_qc_reject_mutation();
