-- ============================================================================
--  WMS — migration 0015: tách guard defect khỏi record hai cột natural key
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  PL/pgSQL phân giải kiểu field trong cả hai nhánh của expression AND, kể cả
--  khi TG_TABLE_NAME đã loại defect. Vì vậy nhánh defect phải RETURN NEW ngay
--  sau khi kiểm tra project, trước khi biểu thức natural key chạm NEW record.
--  Giữ 0014 là lịch sử; bản này là sửa đổi áp dụng cho mọi môi trường.
-- ============================================================================

CREATE OR REPLACE FUNCTION wms_qc_guard_same_joint()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    parent_project BIGINT;
    parent_drawing CITEXT;
    parent_joint CITEXT;
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection_defect' THEN
        SELECT project_id INTO parent_project
        FROM qc_inspection_result WHERE id = NEW.inspection_id;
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
        FROM qc_inspection_result WHERE id = NEW.inspection_id;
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
END
$$;
