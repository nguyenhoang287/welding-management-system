-- 0042 — Xoá 5 bảng cũ đã đánh dấu DEPRECATED ở migration 0033 và bỏ cột
-- punch_item.ndt_result_id. Mọi dữ liệu mối hàn/nghiệm thu đang chạy trên
-- joint, weld_map_row, joint_stage_event, qc_inspection_result và qc_repair.
-- Ghi riêng từng lệnh DROP TABLE để scripts/check-baseline.py đếm chính xác số bảng.

ALTER TABLE IF EXISTS punch_item
    DROP COLUMN IF EXISTS ndt_result_id;

DROP TABLE IF EXISTS ndt_result CASCADE;
DROP TABLE IF EXISTS item_activity CASCADE;
DROP TABLE IF EXISTS quality_event CASCADE;
DROP TABLE IF EXISTS weld_event CASCADE;
DROP TABLE IF EXISTS item CASCADE;
