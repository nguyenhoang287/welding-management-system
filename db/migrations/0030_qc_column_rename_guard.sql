-- 0030 — Tên cột đúng bảng đích và khoá chặt liên kết hai chiều.
-- inspection_id trên qc_inspection_defect/qc_repair thực chất trỏ tới
-- qc_inspection_result; đổi tên để không ai nhầm khi đọc SQL hay DTO.

ALTER TABLE qc_inspection_defect RENAME COLUMN inspection_id TO result_id;
ALTER TABLE qc_repair RENAME COLUMN inspection_id TO result_id;

-- Cập nhật guard cũ cho tên cột mới.
CREATE OR REPLACE FUNCTION wms_qc_guard_same_joint() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    parent_project BIGINT;
    parent_drawing CITEXT;
    parent_joint   CITEXT;
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection_defect' THEN
        SELECT project_id INTO parent_project
        FROM qc_inspection_result WHERE id = NEW.result_id;
        IF parent_project IS NULL THEN
            RAISE EXCEPTION 'QC child record has no matching parent';
        END IF;
        IF parent_project IS DISTINCT FROM NEW.project_id THEN
            RAISE EXCEPTION 'QC child record must have the same project as its parent';
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'qc_inspection_result' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection WHERE id = NEW.inspection_id;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection_result WHERE id = NEW.result_id;
    END IF;

    IF parent_project IS NULL THEN
        RAISE EXCEPTION 'QC child record has no matching parent';
    END IF;
    IF parent_project IS DISTINCT FROM NEW.project_id THEN
        RAISE EXCEPTION 'QC child record must have the same project as its parent';
    END IF;
    IF parent_drawing IS DISTINCT FROM NEW.weld_map_drawing_no
       OR parent_joint IS DISTINCT FROM NEW.joint_no THEN
        RAISE EXCEPTION 'QC child record must have the same weld-map natural key as its parent';
    END IF;
    RETURN NEW;
END $$;

-- qc_inspection.result_inspection_id là bản sao của qc_inspection_result.inspection_id;
-- trước đây không có gì bắt hai chiều khớp nhau.
CREATE OR REPLACE FUNCTION wms_qc_guard_result_backlink() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    parent BIGINT;
BEGIN
    IF NEW.result_inspection_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT r.inspection_id INTO parent
    FROM qc_inspection_result r WHERE r.id = NEW.result_inspection_id;
    IF parent IS DISTINCT FROM NEW.id THEN
        RAISE EXCEPTION 'A result link must point at the result of this inspection';
    END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS trg_qc_result_backlink ON qc_inspection;
CREATE TRIGGER trg_qc_result_backlink
    BEFORE INSERT OR UPDATE OF result_inspection_id ON qc_inspection
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_result_backlink();

-- Guard append-only cũ không so ndt_request_id: lọt qua một cập nhật nhỏ.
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
