-- ============================================================================
--  WMS — migration 0016: change feed thấy cả hai chuyển NULL → fact id của QC
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  qc_inspection.result_inspection_id và qc_repair.reexam_inspection_id là liên kết
--  suy dẫn duy nhất được phép UPDATE. created_at không đổi khi gắn kết quả/re-exam,
--  nên change feed chỉ đọc created_at sẽ không báo client rằng cache đã cũ. Thêm
--  updated_at dành riêng cho change feed: fact vẫn append-only; trigger chỉ cập
--  nhật mốc feed trong đúng hai phép gắn NULL → giá trị.
-- ============================================================================

ALTER TABLE qc_inspection ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ;
ALTER TABLE qc_repair ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ;

CREATE OR REPLACE FUNCTION wms_qc_touch_updated_at()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_inspection_touch_updated_at ON qc_inspection;
CREATE TRIGGER trg_qc_inspection_touch_updated_at
    BEFORE UPDATE OF result_inspection_id ON qc_inspection
    FOR EACH ROW WHEN (OLD.result_inspection_id IS NULL AND NEW.result_inspection_id IS NOT NULL)
    EXECUTE FUNCTION wms_qc_touch_updated_at();

DROP TRIGGER IF EXISTS trg_qc_repair_touch_updated_at ON qc_repair;
CREATE TRIGGER trg_qc_repair_touch_updated_at
    BEFORE UPDATE OF reexam_inspection_id ON qc_repair
    FOR EACH ROW WHEN (OLD.reexam_inspection_id IS NULL AND NEW.reexam_inspection_id IS NOT NULL)
    EXECUTE FUNCTION wms_qc_touch_updated_at();
