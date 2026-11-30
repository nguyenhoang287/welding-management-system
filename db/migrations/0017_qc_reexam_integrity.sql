-- ============================================================================
--  WMS — migration 0017: khóa toàn vẹn vòng repair/re-exam và release hold
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Service đã khoá đúng thứ tự, nhưng DB phải tự bảo vệ các liên kết suy dẫn:
--  mỗi repair chỉ có một request re-exam; result re-exam phải trỏ đúng repair;
--  repair chỉ được trỏ về inspection có repair_id quay lại chính nó; release
--  không được trỏ tới release. Những quy tắc này không thể chỉ dựa vào API.
-- ============================================================================

CREATE UNIQUE INDEX IF NOT EXISTS idx_qc_inspection_one_reexam
    ON qc_inspection (repair_id) WHERE repair_id IS NOT NULL;

CREATE OR REPLACE FUNCTION wms_qc_guard_reexam_result()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    linked_repair BIGINT;
BEGIN
    IF NEW.reexamines_repair_id IS NOT NULL THEN
        SELECT repair_id INTO linked_repair FROM qc_inspection WHERE id = NEW.inspection_id;
        IF linked_repair IS DISTINCT FROM NEW.reexamines_repair_id THEN
            RAISE EXCEPTION 'A re-exam result must reference the repair linked to its inspection';
        END IF;
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_result_reexam_link ON qc_inspection_result;
CREATE TRIGGER trg_qc_result_reexam_link
    BEFORE INSERT ON qc_inspection_result
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_reexam_result();

CREATE OR REPLACE FUNCTION wms_qc_guard_repair_reexam_link()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    linked_repair BIGINT;
    result_repair BIGINT;
BEGIN
    IF NEW.reexam_inspection_id IS NOT NULL THEN
        SELECT repair_id INTO linked_repair FROM qc_inspection WHERE id = NEW.reexam_inspection_id;
        SELECT reexamines_repair_id INTO result_repair
        FROM qc_inspection_result WHERE inspection_id = NEW.reexam_inspection_id;
        IF linked_repair IS DISTINCT FROM OLD.id OR result_repair IS DISTINCT FROM OLD.id THEN
            RAISE EXCEPTION 'A repair can close only its own linked re-exam result';
        END IF;
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_repair_reexam_link_guard ON qc_repair;
CREATE TRIGGER trg_qc_repair_reexam_link_guard
    BEFORE UPDATE OF reexam_inspection_id ON qc_repair
    FOR EACH ROW WHEN (NEW.reexam_inspection_id IS NOT NULL)
    EXECUTE FUNCTION wms_qc_guard_repair_reexam_link();

CREATE OR REPLACE FUNCTION wms_qc_guard_hold_release()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    held_project BIGINT;
    held_action TEXT;
BEGIN
    IF NEW.action = 'Release' THEN
        SELECT project_id, action INTO held_project, held_action
        FROM qc_hold_event WHERE id = NEW.hold_id;
        IF held_project IS DISTINCT FROM NEW.project_id OR held_action IS DISTINCT FROM 'Set' THEN
            RAISE EXCEPTION 'A QC release must reference an open Set hold in the same project';
        END IF;
        IF EXISTS (SELECT 1 FROM qc_hold_event WHERE hold_id = NEW.hold_id AND action = 'Release') THEN
            RAISE EXCEPTION 'This QC hold has already been released';
        END IF;
    END IF;
    RETURN NEW;
END
$$;
