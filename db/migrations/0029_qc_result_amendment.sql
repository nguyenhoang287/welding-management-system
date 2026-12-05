-- 0029 — Amend kết quả QC có maker-checker + một không gian số báo cáo.
-- Bản gốc không bị sửa: mỗi thay đổi là một bản ghi Prepared -> Applied, do
-- một người đề xuất và một người KHÁC duyệt. Giá trị hiệu lực là amendment
-- Applied mới nhất; qc_data::load đọc qua LATERAL.

CREATE TABLE IF NOT EXISTS qc_inspection_result_amendment (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    result_id     BIGINT NOT NULL REFERENCES qc_inspection_result(id),
    status        TEXT NOT NULL DEFAULT 'Prepared'
                  CHECK (status IN ('Prepared','Applied','Rejected')),
    reason        TEXT NOT NULL CHECK (btrim(reason) <> ''),
    before_json   JSONB NOT NULL,
    after_json    JSONB NOT NULL,
    proposed_by   BIGINT NOT NULL REFERENCES app_user(id),
    proposed_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_by    BIGINT REFERENCES app_user(id),
    decided_at    TIMESTAMPTZ,
    decision_note TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_qc_amendment_open
    ON qc_inspection_result_amendment (result_id) WHERE status = 'Prepared';
CREATE INDEX IF NOT EXISTS idx_qc_amendment_project_created
    ON qc_inspection_result_amendment (project_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_qc_amendment_result
    ON qc_inspection_result_amendment (result_id, id DESC);

CREATE TABLE IF NOT EXISTS qc_report_number (
    project_id     BIGINT NOT NULL REFERENCES project(id),
    report_no_key  TEXT NOT NULL,
    source         TEXT NOT NULL CHECK (source IN ('Result','Document')),
    result_id      BIGINT REFERENCES qc_inspection_result(id),
    amendment_id   BIGINT REFERENCES qc_inspection_result_amendment(id),
    document_id    BIGINT REFERENCES report_document(id),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, report_no_key)
);
CREATE INDEX IF NOT EXISTS idx_qc_report_number_result ON qc_report_number (result_id) WHERE result_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_qc_report_number_document ON qc_report_number (document_id) WHERE document_id IS NOT NULL;

INSERT INTO qc_report_number (project_id, report_no_key, source, result_id)
SELECT project_id, lower(btrim(report_no)), 'Result', id
FROM qc_inspection_result
WHERE report_no IS NOT NULL AND btrim(report_no) <> ''
ON CONFLICT (project_id, report_no_key) DO NOTHING;
INSERT INTO qc_report_number (project_id, report_no_key, source, document_id)
SELECT project_id, lower(btrim(report_no)), 'Document', id
FROM report_document
WHERE report_no IS NOT NULL AND btrim(report_no) <> ''
ON CONFLICT (project_id, report_no_key) DO NOTHING;

CREATE OR REPLACE FUNCTION wms_qc_amendment_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'QC amendment history is append-only';
    END IF;
    IF NEW.result_id IS DISTINCT FROM OLD.result_id
       OR NEW.project_id IS DISTINCT FROM OLD.project_id
       OR NEW.proposed_by IS DISTINCT FROM OLD.proposed_by
       OR NEW.proposed_at IS DISTINCT FROM OLD.proposed_at
       OR NEW.reason IS DISTINCT FROM OLD.reason
       OR NEW.before_json IS DISTINCT FROM OLD.before_json THEN
        RAISE EXCEPTION 'QC amendment identity and reason are immutable';
    END IF;
    IF NEW.decided_by IS NOT NULL AND NEW.decided_by = OLD.proposed_by THEN
        RAISE EXCEPTION 'QC amendment maker-checker forbids self-approval';
    END IF;
    IF OLD.status IN ('Applied','Rejected') AND NEW.* IS DISTINCT FROM OLD.* THEN
        RAISE EXCEPTION 'A decided QC amendment is frozen';
    END IF;
    IF NEW.status = 'Applied' THEN
        IF NEW.decided_by IS NULL OR NEW.decided_at IS NULL
           OR NEW.decision_note IS NULL OR btrim(NEW.decision_note) = ''
           OR NEW.after_json = NEW.before_json THEN
            RAISE EXCEPTION 'QC amendment approval needs actor, time, note and a real change';
        END IF;
    ELSIF NEW.status = 'Rejected' THEN
        IF NEW.decided_by IS NULL OR NEW.decided_at IS NULL
           OR NEW.decision_note IS NULL OR btrim(NEW.decision_note) = '' THEN
            RAISE EXCEPTION 'QC amendment rejection needs actor, time and note';
        END IF;
    ELSIF NEW.status <> 'Prepared' THEN
        RAISE EXCEPTION 'Unknown QC amendment status';
    END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS trg_qc_amendment_guard ON qc_inspection_result_amendment;
CREATE TRIGGER trg_qc_amendment_guard BEFORE UPDATE OR DELETE ON qc_inspection_result_amendment
    FOR EACH ROW EXECUTE FUNCTION wms_qc_amendment_guard();

-- DB backstop: dịch vụ đã kiểm tra 422 trước, trigger chỉ chặn trường hợp
-- hai luồng ghi cùng lúc cùng một số báo cáo.
CREATE OR REPLACE FUNCTION wms_qc_report_number_sync() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE k TEXT; src TEXT; rid BIGINT; aid BIGINT; did BIGINT;
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection_result' THEN
        k := lower(btrim(NEW.report_no)); src := 'Result'; rid := NEW.id;
    ELSIF TG_TABLE_NAME = 'report_document' THEN
        k := lower(btrim(NEW.report_no)); src := 'Document'; did := NEW.id;
    ELSIF TG_TABLE_NAME = 'qc_inspection_result_amendment' THEN
        IF NEW.status <> 'Applied' THEN RETURN NEW; END IF;
        k := lower(btrim(COALESCE(NEW.after_json->>'reportNo', NEW.after_json->>'report_no')));
        src := 'Result'; aid := NEW.id;
    END IF;
    IF k IS NULL OR k = '' THEN RETURN NEW; END IF;
    INSERT INTO qc_report_number (project_id, report_no_key, source, result_id, amendment_id, document_id)
    VALUES (NEW.project_id, k, src, rid, aid, did)
    ON CONFLICT (project_id, report_no_key) DO NOTHING;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS trg_qc_report_number_result ON qc_inspection_result;
CREATE TRIGGER trg_qc_report_number_result AFTER INSERT ON qc_inspection_result
    FOR EACH ROW EXECUTE FUNCTION wms_qc_report_number_sync();
DROP TRIGGER IF EXISTS trg_qc_report_number_document ON report_document;
CREATE TRIGGER trg_qc_report_number_document AFTER INSERT OR UPDATE OF report_no ON report_document
    FOR EACH ROW EXECUTE FUNCTION wms_qc_report_number_sync();
DROP TRIGGER IF EXISTS trg_qc_report_number_amendment ON qc_inspection_result_amendment;
CREATE TRIGGER trg_qc_report_number_amendment AFTER UPDATE OF status ON qc_inspection_result_amendment
    FOR EACH ROW EXECUTE FUNCTION wms_qc_report_number_sync();
