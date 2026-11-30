-- ============================================================================
--  WMS — migration 0014: sửa guard natural key cho qc_inspection_defect
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  qc_inspection_defect không lưu weld_map_drawing_no/joint_no; natural key được
--  kế thừa từ qc_inspection_result qua inspection_id. Function dùng chung của
--  0011 vẫn truy cập hai cột không tồn tại trên defect nên mọi lần thêm defect
--  đều lỗi 42703. Nhánh defect phải kiểm tra cùng project với result cha; hai
--  cột natural key đã được result cha bảo vệ bằng trigger riêng.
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
    IF TG_TABLE_NAME = 'qc_inspection_result' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection WHERE id = NEW.inspection_id;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection_result WHERE id = NEW.inspection_id;
    ELSIF TG_TABLE_NAME = 'qc_inspection_defect' THEN
        SELECT project_id INTO parent_project
        FROM qc_inspection_result WHERE id = NEW.inspection_id;
    END IF;

    IF parent_project IS NULL THEN
        RAISE EXCEPTION 'QC child record has no matching parent';
    END IF;

    IF parent_project IS DISTINCT FROM NEW.project_id THEN
        RAISE EXCEPTION 'QC child record must have the same project as its parent';
    END IF;

    IF TG_TABLE_NAME <> 'qc_inspection_defect'
       AND (parent_drawing IS DISTINCT FROM NEW.weld_map_drawing_no
            OR parent_joint IS DISTINCT FROM NEW.joint_no) THEN
        RAISE EXCEPTION 'QC child record must have the same weld-map natural key as its parent';
    END IF;
    RETURN NEW;
END
$$;
