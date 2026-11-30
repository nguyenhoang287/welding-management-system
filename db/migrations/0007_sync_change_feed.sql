-- ============================================================================
--  WMS — migration 0007: chỉ mục cho CHANGE FEED (đồng bộ desktop)
--  Hệ thống quản lý dự án hàn
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Desktop giữ một bản chụp những màn đã xem để vẫn đọc được khi mất mạng tới
--  server. Bản chụp đó phải biết "từ lúc tôi đọc, server có gì đổi" — nếu không
--  thì màn hình phục vụ dữ liệu cũ mà không ai biết.
--
--  Câu hỏi đó trả lời bằng GET /api/v1/changes?since=... — quét các bảng có
--  updated_at lớn hơn mốc thời gian. Hiện tại KHÔNG có index nào trên updated_at
--  (0001 chỉ đánh index theo khoá nghiệp vụ), nên mỗi lần hỏi là một lần quét
--  TOÀN BẢNG cho mỗi bảng được hỏi. Trên một dự án vài chục nghìn mối hàn, một
--  client hỏi mỗi phút sẽ đọc cả bảng mỗi phút.
--
--  MIGRATION NÀY CHỈ THÊM INDEX. Không bảng mới, không cột mới, không đổi kiểu:
--  - Nó KHÔNG biến updated_at thành change sequence. updated_at do câu SQL của
--    ứng dụng ghi (now() = thời điểm BẮT ĐẦU transaction), nên hai transaction
--    chạy chồng có thể commit lệch thứ tự. Vì thế client lùi mốc 2 phút mỗi lần
--    hỏi (SyncOptions.ChangeCursorOverlap) — feed chỉ dùng để LÀM MỚI bản chụp,
--    không phải để sao chép dữ liệu, nên một dòng bị bỏ sót tạm thời không phải
--    mất dữ liệu.
--  - Nó KHÔNG thêm tombstone. Hàng xoá mềm vẫn còn dòng (deleted_at), nên vẫn
--    xuất hiện trong feed với deleted_at khác null — client chỉ cần biết "bản
--    chụp này cũ" chứ không cần một bản ghi xoá riêng.
--
--  QUY TẮC (giữ đúng quy ước của 0001..0006):
--  - KHÔNG có BEGIN;/COMMIT;. Runner tự bọc transaction quanh mỗi file.
--  - IF NOT EXISTS ở mọi CREATE INDEX ⇒ chạy lại được nhiều lần.
--  - Không đụng file migration đã áp; file này là hồ sơ mới.
-- ============================================================================

-- ---------------------------------------------------------------- cấp công ty
-- Cùng một mẫu: (updated_at, id) để vừa lọc theo mốc vừa phân trang ổn định.
-- id đi sau updated_at vì nhiều dòng có thể chia sẻ một mốc thời gian (cùng
-- transaction, hoặc now() trong cùng một millisecond) — không có id thì một
-- trang có thể lặp lại hoặc bỏ sót dòng ở ranh giới.

CREATE INDEX IF NOT EXISTS idx_welder_updated ON welder (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_certificate_updated ON certificate (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_supplier_updated ON supplier (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_employment_updated ON welder_employment (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_availability_updated ON availability_block (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_training_updated ON training_record (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_task_updated ON task (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_attachment_updated ON attachment (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_project_updated ON project (updated_at, id);

-- ---------------------------------------------------------------- cấp dự án
-- Dự án đứng đầu tiên: mọi câu hỏi của client đều nhắm MỘT dự án, nên
-- (project_id, updated_at, id) phục vụ đúng hình dạng truy vấn đó. Đảo thứ tự
-- sẽ buộc PostgreSQL quét index rồi lọc project_id — đúng cái đang muốn tránh.

CREATE INDEX IF NOT EXISTS idx_drawing_project_updated
    ON drawing (project_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_material_item_project_updated
    ON material_item (project_id, updated_at, id);

-- Batch nhập weld map là APPEND-ONLY: nó không có updated_at (mô hình A trong
-- api-contract §1.2), nên mốc của nó là created_at. Một batch mới nghĩa là cả
-- bảng weld_map_row của dự án vừa đổi.
CREATE INDEX IF NOT EXISTS idx_qac_batch_project_created
    ON qac_import_batch (project_id, created_at, id);

-- weld_map_row cũng append-only và có project_id; dùng created_at như batch.
-- Index này phục vụ "dòng weld map mới từ lúc X" cho client đang xem bảng.
CREATE INDEX IF NOT EXISTS idx_weld_map_row_project_created
    ON weld_map_row (project_id, created_at, id);
