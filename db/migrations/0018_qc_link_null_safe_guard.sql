-- ============================================================================
--  WMS — migration 0018: so sánh NULL-AN TOÀN trong trigger append-only của QC
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  0013 cho phép đúng một chuyển đổi: gắn result_inspection_id (hoặc
--  reexam_inspection_id) vào một dòng fact. Nhưng nó so sánh các cột nullable
--  bằng `NEW.x = OLD.x`. Trong SQL, `NULL = NULL` là NULL chứ không phải TRUE,
--  nên cả biểu thức IF thành NULL và rơi xuống RAISE. Kết quả: mọi request có
--  `request_no`/`coverage_percent`/`notes`/`welder_id`... đang NULL đều không
--  link được result — API trả 500 internal_error.
--
--  Test tích hợp không bắt được vì helper luôn điền requestNo; chỉ smoke thật
--  (Rust client, requestNo = null) mới lộ. Đây là bug đúng nghĩa của dữ liệu,
--  không phải của riêng client nào.
--
--  Sửa: dùng IS NOT DISTINCT FROM cho MỌI cột nullable. Với cột NOT NULL hai
--  cách viết tương đương, nhưng dùng đồng nhất để lần sau thêm cột không lặp
--  lại lỗi này.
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
           AND NEW.created_by IS NOT DISTINCT FROM OLD.created_by THEN
            RETURN NEW;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        IF OLD.reexam_inspection_id IS NULL
           AND NEW.reexam_inspection_id IS NOT NULL
           AND NEW.inspection_id IS NOT DISTINCT FROM OLD.inspection_id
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
END
$$;
