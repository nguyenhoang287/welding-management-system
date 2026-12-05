-- 0033 — Đánh dấu bảng cũ đãDeprecated. Không xoá dữ liệu.
COMMENT ON TABLE item IS 'DEPRECATED (05/12/2026): thay bằng joint + weld_map_row; xem docs/qc-data-control-mapping-import-export-plan.md';
COMMENT ON TABLE item_activity IS 'DEPRECATED (05/12/2026): thay bằng joint_stage_event + qc_inspection; xem docs/qc-data-control-mapping-import-export-plan.md';
COMMENT ON TABLE ndt_result IS 'DEPRECATED (05/12/2026): nguồn kết quả NDT là qc_inspection_result; xem docs/qc-data-control-mapping-import-export-plan.md';
COMMENT ON TABLE quality_event IS 'DEPRECATED (05/12/2026): thay bằng qc_inspection_result/qc_repair; xem docs/qc-data-control-mapping-import-export-plan.md';
COMMENT ON TABLE weld_event IS 'DEPRECATED (05/12/2026): thay bằng joint_stage_event; xem docs/qc-data-control-mapping-import-export-plan.md';
COMMENT ON COLUMN punch_item.ndt_result_id IS 'DEPRECATED (05/12/2026): bảng ndt_result đã deprecated; punch item nên trỏ qc_inspection_result';
