-- Bảng blob và upload tạm.
--
-- LÝ DO: bốn bảng nghiệp vụ đã tham chiếu `*_blob_sha256` (attachment, weld_map_row,
-- material_item, itp_signoff) và api-contract §4.3 nói rõ "DB giữ sha256 + sizeBytes
-- + contentType + fileName" — nhưng **không có bảng nào giữ metadata đó**. Chỉ có
-- con trỏ tới một hash mà không có gì để tra.
--
-- Hệ quả nếu không có bảng này: server phải đo kích thước file bằng cách mở file
-- trên đĩa mỗi lần trả lời HEAD /blobs/{sha256}, và `contentType` phải đoán lại
-- từ tên file. Metadata của một file là thứ không nên đoán.
--
-- Bảng này là **hạ tầng**, không phải bảng nghiệp vụ: nó không có `version`, không
-- có xoá mềm, và không thuộc mô hình A/B của api-contract §1.2.

-- Một blob: nội dung file nằm trên file share, DB chỉ giữ siêu dữ liệu.
-- `sha256` là khoá: nội dung giống nhau ⇒ cùng một dòng ⇒ tự dedupe.
CREATE TABLE IF NOT EXISTS blob (
    sha256         TEXT NOT NULL PRIMARY KEY,
    size_bytes     BIGINT NOT NULL CHECK (size_bytes >= 0),
    content_type   TEXT NOT NULL,
    -- Tên file gốc. Chỉ để hiển thị khi tải về; CHUNGTÁI nội dung không phụ thuộc
    -- vào nó (content_type mới là thứ quyết định).
    file_name      TEXT,
    -- Đường dẫn tương đối trên file share. `NULL` nghĩa là nội dung đã bị dọn
    -- nhưng dòng vẫn còn, để biết rằng nó ĐÃ từng tồn tại.
    storage_rel    TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by     BIGINT REFERENCES app_user(id),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by     BIGINT REFERENCES app_user(id)
);

-- Tra cứu theo tên file: "file này tôi tải lên tháng trước tên gì?".
CREATE INDEX IF NOT EXISTS idx_blob_file_name ON blob (file_name);

-- Upload tạm, cho file lớn tải lên nhiều phần.
--
-- Một upload CHƯA hoàn tất thì chưa có `sha256` — nội dung chưa được tính hash
-- cho tới khi server nhận đủ. Cho tới lúc đó nó là "tạm", và tạm thì phải dọn
-- được, nên nó có `expires_at` và một index theo nó.
CREATE TABLE IF NOT EXISTS blob_upload (
    id              TEXT NOT NULL PRIMARY KEY,
    org_id          BIGINT NOT NULL REFERENCES org(id),
    file_name       TEXT,
    content_type    TEXT,
    size_bytes      BIGINT CHECK (size_bytes IS NULL OR size_bytes >= 0),
    -- Số byte đã nhận. Client dùng cái này để tiếp tục, không tải lại từ đầu.
    received_bytes  BIGINT NOT NULL DEFAULT 0,
    -- Nơi đang chứa phần tử đã nhận.
    storage_rel     TEXT,
    -- Hash do CLIENT tính, nếu client muốn: nó là bằng chứng, và server kiểm
    -- lại khi hoàn tất. NULL nghĩa là server tự tính.
    client_sha256   TEXT,
    expires_at      TIMESTAMPTZ NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id)
);

-- Dọn các upload quá hạn: quét theo expires_at rồi xoá.
CREATE INDEX IF NOT EXISTS idx_blob_upload_expires ON blob_upload (expires_at);
-- Truy vấn "upload này của ai, còn bao nhiêu byte".
CREATE INDEX IF NOT EXISTS idx_blob_upload_org ON blob_upload (org_id, id);
