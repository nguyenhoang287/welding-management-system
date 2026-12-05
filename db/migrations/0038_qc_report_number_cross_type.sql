-- 0038 — Một số báo cáo chỉ thuộc MỘT nguồn (result hoặc document).
-- 0029 chỉ bỏ qua xung đột giữa hai nguồn, nên cùng một số có thể vừa là
-- result vừa là report document. Trigger giờ ném lỗi 23505 để tầng service
-- trả 422 thay vì để hai hồ sơ tranh nhau một số.

CREATE OR REPLACE FUNCTION wms_qc_report_number_sync() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    k TEXT;
    src TEXT;
    rid BIGINT;
    aid BIGINT;
    did BIGINT;
    owner TEXT;
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection_result' THEN
        k := lower(btrim(NEW.report_no)); src := 'Result'; rid := NEW.id;
    ELSIF TG_TABLE_NAME = 'report_document' THEN
        k := lower(btrim(NEW.report_no)); src := 'Document'; did := NEW.id;
    ELSIF TG_TABLE_NAME = 'qc_inspection_result_amendment' THEN
        IF NEW.status <> 'Applied' THEN
            RETURN NEW;
        END IF;
        k := lower(btrim(COALESCE(NEW.after_json->>'reportNo', NEW.after_json->>'report_no')));
        src := 'Result'; aid := NEW.id;
    END IF;
    IF k IS NULL OR k = '' THEN
        RETURN NEW;
    END IF;

    INSERT INTO qc_report_number (project_id, report_no_key, source, result_id, amendment_id, document_id)
    VALUES (NEW.project_id, k, src, rid, aid, did)
    ON CONFLICT (project_id, report_no_key) DO NOTHING;

    IF NOT FOUND THEN
        SELECT source INTO owner
        FROM qc_report_number
        WHERE project_id = NEW.project_id AND report_no_key = k;
        IF owner IS DISTINCT FROM src THEN
            RAISE EXCEPTION 'Report number already belongs to a % record', owner
                USING ERRCODE = '23505';
        END IF;
    END IF;
    RETURN NEW;
END $$;