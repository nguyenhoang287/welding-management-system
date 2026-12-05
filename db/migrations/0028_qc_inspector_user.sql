-- 0028 — Inspector là tài khoản thao tác, không còn ô text tự do.
-- Cột text cũ được giữ làm snapshot/legacy để không phá file Excel khách.
-- Backfill là một chuyển đổi NULL -> id duy nhất được phép trong guard append-only.

ALTER TABLE qc_inspection ADD COLUMN IF NOT EXISTS inspector_user_id BIGINT REFERENCES app_user(id);
ALTER TABLE qc_inspection_result ADD COLUMN IF NOT EXISTS inspector_user_id BIGINT REFERENCES app_user(id);

CREATE OR REPLACE FUNCTION wms_qc_reject_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection' THEN
        IF (OLD.result_inspection_id IS NULL
           AND NEW.result_inspection_id IS NOT NULL
           AND NEW.repair_id IS NOT DISTINCT FROM OLD.repair_id
           AND NEW.request_id IS NOT DISTINCT FROM OLD.request_id
           AND NEW.ndt_request_id IS NOT DISTINCT FROM OLD.ndt_request_id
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

UPDATE qc_inspection
SET inspector_user_id = created_by
WHERE inspector_user_id IS NULL AND created_by IS NOT NULL;
UPDATE qc_inspection_result r
SET inspector_user_id = COALESCE(r.created_by, i.created_by)
FROM qc_inspection i
WHERE r.inspector_user_id IS NULL AND i.id = r.inspection_id;

CREATE INDEX IF NOT EXISTS idx_qc_inspection_inspector
    ON qc_inspection (inspector_user_id) WHERE inspector_user_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_qc_inspection_result_inspector
    ON qc_inspection_result (inspector_user_id) WHERE inspector_user_id IS NOT NULL;
