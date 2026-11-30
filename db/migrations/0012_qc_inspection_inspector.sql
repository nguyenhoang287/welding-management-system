-- Migration 0011 đã được áp trên một số môi trường trước khi cột inspector
-- được bổ sung. Giữ 0011 là lịch sử; migration này thêm cột cho schema mới và
-- sửa schema cũ mà không cần reset dữ liệu.
ALTER TABLE qc_inspection
    ADD COLUMN IF NOT EXISTS inspector TEXT;

-- Gắn kết quả là chuyển NULL → fact id trong cùng transaction. Trigger của
-- 0011 phải bảo vệ mọi cột fact, gồm cả inspector vừa thêm ở trên.
CREATE OR REPLACE FUNCTION wms_qc_reject_mutation()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection' THEN
        IF NEW.* IS DISTINCT FROM OLD.*
           AND NEW.request_id = OLD.request_id
           AND NEW.project_id = OLD.project_id
           AND NEW.weld_map_drawing_no = OLD.weld_map_drawing_no
           AND NEW.joint_no = OLD.joint_no
           AND NEW.method = OLD.method
           AND NEW.request_date = OLD.request_date
           AND NEW.request_no = OLD.request_no
           AND NEW.inspector = OLD.inspector
           AND NEW.coverage_percent = OLD.coverage_percent
           AND NEW.notes = OLD.notes
           AND NEW.created_at = OLD.created_at
           AND NEW.created_by = OLD.created_by
           AND OLD.result_inspection_id IS NULL
           AND NEW.result_inspection_id IS NOT NULL
           AND OLD.repair_id = NEW.repair_id THEN
            RETURN NEW;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        IF NEW.* IS DISTINCT FROM OLD.*
           AND NEW.inspection_id = OLD.inspection_id
           AND NEW.project_id = OLD.project_id
           AND NEW.weld_map_drawing_no = OLD.weld_map_drawing_no
           AND NEW.joint_no = OLD.joint_no
           AND NEW.repair_date = OLD.repair_date
           AND NEW.welder_id = OLD.welder_id
           AND NEW.wps_revision_id = OLD.wps_revision_id
           AND NEW.certificate_id = OLD.certificate_id
           AND NEW.required_reexam_method = OLD.required_reexam_method
           AND NEW.notes = OLD.notes
           AND NEW.created_at = OLD.created_at
           AND NEW.created_by = OLD.created_by
           AND OLD.reexam_inspection_id IS NULL
           AND NEW.reexam_inspection_id IS NOT NULL THEN
            RETURN NEW;
        END IF;
    END IF;

    RAISE EXCEPTION 'QC history is append-only; table % cannot be updated or deleted', TG_TABLE_NAME;
END
$$;
