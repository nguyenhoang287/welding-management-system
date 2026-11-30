-- ============================================================================
--  WMS — migration 0013: vá đúng chuyển NULL → result_inspection_id của QC
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Trigger append-only của 0012 yêu cầu đồng thời result_inspection_id và
--  repair_id cùng chuyển NULL → giá trị. Điều đó phù hợp một số luồng sửa chữa
--  nhưng KHÔNG đúng với kết quả thường: một request thường chỉ nhận result id.
--  Khi gắn result, trigger phải cho phép repair_id giữ NULL, nhưng vẫn bảo vệ
--  mọi cột fact và mọi liên kết đã có.
-- ============================================================================

CREATE OR REPLACE FUNCTION wms_qc_reject_mutation()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection' THEN
        IF OLD.result_inspection_id IS NULL
           AND NEW.result_inspection_id IS NOT NULL
           AND NEW.repair_id IS NOT DISTINCT FROM OLD.repair_id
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
           AND NEW.created_by = OLD.created_by THEN
            RETURN NEW;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        IF OLD.reexam_inspection_id IS NULL
           AND NEW.reexam_inspection_id IS NOT NULL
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
           AND NEW.created_by = OLD.created_by THEN
            RETURN NEW;
        END IF;
    END IF;

    RAISE EXCEPTION 'QC history is append-only; table % cannot be updated or deleted', TG_TABLE_NAME;
END
$$;
