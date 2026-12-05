-- 0031 — Lưu vết từng lần import QC / Data Control.
-- Audit_log trước đây ghi entity qc_import_batch nhưng không có bảng nào ở
-- sau nó: không có SHA-256, sheet, mapping revision hay raw row để đối soát.

CREATE TABLE IF NOT EXISTS qc_import_batch (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id        BIGINT NOT NULL REFERENCES project(id),
    dataset_kind      TEXT NOT NULL CHECK (dataset_kind IN ('QC','DataControl')),
    source_name       TEXT NOT NULL,
    source_sha256     TEXT NOT NULL,
    source_sheet      TEXT NOT NULL,
    row_count         INTEGER NOT NULL,
    mapping_revision  TEXT NOT NULL,
    operation_id      TEXT,
    imported_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by        BIGINT REFERENCES app_user(id)
);
CREATE INDEX IF NOT EXISTS idx_qc_import_batch_project_created
    ON qc_import_batch (project_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_qc_import_batch_kind
    ON qc_import_batch (project_id, dataset_kind, imported_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS qc_import_source_row (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    batch_id    BIGINT NOT NULL REFERENCES qc_import_batch(id) ON DELETE CASCADE,
    source_row  INTEGER NOT NULL,
    fields_json JSONB NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_qc_import_source_row
    ON qc_import_source_row (batch_id, source_row);
