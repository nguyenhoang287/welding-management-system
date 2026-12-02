-- ============================================================================
--  WMS — migration 0024: Request NDT và method PAUT
--  Hệ thống quản lý dự án hàn
--
--  VÌ SAO:
--  1. Weld map có cột PAUTPercent nhưng catalogue QC không có method PAUT,
--     nên một joint yêu cầu PAUT 100% vẫn bị báo "thiếu bằng chứng". Thêm PAUT
--     vào hai CHECK của bảng QC; catalogue CODE đã đổi trong wms-core/contract.
--  2. Request NDT là MỘT chứng từ: header (số request, ngày, nhà thầu) + các
--     dòng là qc_inspection Pending. Không lưu kết quả trên header — kết quả
--     vẫn là qc_inspection_result append-only. Nhà thầu điền vào cùng một file
--     xlsx mình nhận, nên import đi thẳng qua qc/inspections:import.
--
--  QUY TẮC: KHÔNG BEGIN/COMMIT; IF EXISTS ở DROP; file đã chạy là lịch sử.
-- ============================================================================

ALTER TABLE qc_inspection
    DROP CONSTRAINT IF EXISTS qc_inspection_method_check;
ALTER TABLE qc_inspection
    ADD CONSTRAINT qc_inspection_method_check
    CHECK (method IN ('FitUp','VT','RT','UT','MT','PT','PMI','PWHT','PAUT'));

ALTER TABLE qc_repair
    DROP CONSTRAINT IF EXISTS qc_repair_required_reexam_method_check;
ALTER TABLE qc_repair
    ADD CONSTRAINT qc_repair_required_reexam_method_check
    CHECK (required_reexam_method IN ('FitUp','VT','RT','UT','MT','PT','PMI','PWHT','PAUT'));

CREATE TABLE IF NOT EXISTS qc_ndt_request (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    request_no    TEXT NOT NULL,
    request_date  DATE NOT NULL,
    issued_to     TEXT,
    notes         TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by    BIGINT REFERENCES app_user(id)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_qc_ndt_request_no
    ON qc_ndt_request (project_id, request_no);
CREATE INDEX IF NOT EXISTS idx_qc_ndt_request_project_created
    ON qc_ndt_request (project_id, created_at, id);

ALTER TABLE qc_inspection
    ADD COLUMN IF NOT EXISTS ndt_request_id BIGINT REFERENCES qc_ndt_request(id);
CREATE INDEX IF NOT EXISTS idx_qc_inspection_ndt_request
    ON qc_inspection (ndt_request_id);
