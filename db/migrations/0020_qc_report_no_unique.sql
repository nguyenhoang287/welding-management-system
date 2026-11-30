-- ============================================================================
--  WMS — migration 0020: report_no của QC là duy nhất trong một dự án
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  0011 chỉ đánh index THƯỜNG trên (project_id, report_no). Service có kiểm tra
--  trước khi ghi, nhưng hai request đồng thời (hoặc import chạy song song) đều
--  qua được kiểm tra đó rồi cùng ghi — hai kết quả QC mang CÙNG một số báo cáo,
--  và không có version nào cứu được vì bằng chứng là append-only. Ràng buộc
--  phải do DATABASE giữ, không phải do một lượt SELECT may mắn.
--
--  KHOÁ SO SÁNH:
--  project_id + lower(btrim(report_no)), CHỈ khi report_no không rỗng. Số báo
--  cáo là văn bản tự do do người dùng gõ: " RT-1 " và "rt-1" là một báo cáo.
--  Dấu cách đầu/cuối bị bỏ vì API và import đều lưu bản đã trim; so sánh
--  lower() vì không ai đọc "rt-1" khác "RT-1". Báo cáo để trống vẫn được phép
--  trên nhiều dòng — đó là "chưa có số", không phải một số trùng.
--
--  DỮ LIỆU ĐÃ TRÙNG:
--  Không tự sửa. Fact QC là append-only: gộp/xoá/đổi số hộ là làm sai hồ sơ đã
--  ký. Migration DỪNG trước khi tạo index và nêu rõ dự án/số báo cáo trùng để
--  người quản trị quyết định (thêm attempt mới là đường duy nhất để sửa).
--
--  QUY TẮC: KHÔNG BEGIN;/COMMIT; (runner tự bọc), IF NOT EXISTS mọi chỗ.
-- ============================================================================

-- Kiểm tra trùng TRƯỚC khi tạo index: nếu để CREATE UNIQUE INDEX tự ném lỗi thì
-- thông báo chỉ nêu MỘT cặp khoá và không nói dự án nào. Danh sách dưới đây gom
-- tối đa 20 nhóm để thông báo còn đọc được.
DO $$
DECLARE
    duplicates TEXT;
BEGIN
    SELECT string_agg(
               format('project_id=%s report_no=%s (%s rows)', d.project_id, d.report_key, d.rows),
               '; ' ORDER BY d.project_id, d.report_key)
    INTO duplicates
    FROM (
        SELECT project_id, lower(btrim(report_no)) AS report_key, count(*) AS rows
        FROM qc_inspection_result
        WHERE report_no IS NOT NULL AND btrim(report_no) <> ''
        GROUP BY project_id, lower(btrim(report_no))
        HAVING count(*) > 1
        ORDER BY project_id, report_key
        LIMIT 20
    ) d;

    IF duplicates IS NOT NULL THEN
        RAISE EXCEPTION
            'Migration 0020 dừng: report_no của QC đang trùng trong cùng dự án: %',
            duplicates
            USING HINT = 'Bằng chứng QC là append-only nên không tự sửa. Hãy rà các dòng '
                         'trùng và ghi attempt mới với số báo cáo đúng trước khi chạy lại '
                         'migration; đổi số hộ sẽ làm sai hồ sơ đã phát hành.';
    END IF;
END
$$;

-- Index thường của 0011 không còn phục vụ câu truy vấn nào: tìm số báo cáo giờ
-- so sánh lower(btrim(report_no)) đúng như index duy nhất bên dưới. Bỏ nó đi để
-- mỗi lần ghi chỉ phải bảo trì MỘT index thay vì hai. (File 0011 vẫn là hồ sơ
-- lịch sử; việc bỏ index nằm ở migration mới này.)
DROP INDEX IF EXISTS idx_qc_inspection_result_report;

CREATE UNIQUE INDEX IF NOT EXISTS uq_qc_inspection_result_report_key
    ON qc_inspection_result (project_id, lower(btrim(report_no)))
    WHERE report_no IS NOT NULL AND btrim(report_no) <> '';
