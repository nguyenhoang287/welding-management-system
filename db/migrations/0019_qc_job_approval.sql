-- ============================================================================
-- WMS — migration 0019: phê duyệt QC job và khóa năng lực tại ngày sửa
--
-- VÌ SAO CÓ MIGRATION NÀY:
-- Evidence inspection/defect/repair/hold vẫn là fact append-only. Job approval
-- không sửa các fact đó: nó ghi MỘT phê duyệt kèm snapshot điều kiện tại thời điểm
-- duyệt. Qualification không ghi thêm bảng trạng thái; kết quả được suy dẫn từ
-- certificate + WPS tại ngày hành động và lưu vào snapshot approval để truy vết.
--
-- Natural key mối hàn vẫn là project_id + weld_map_drawing_no + joint_no.
-- Chỉ prepared_by -> approved_by là chuyển trạng thái có kiểm soát; nội dung job
-- và snapshot không bao giờ bị ghi đè. Không có PATCH/DELETE hồ sơ QC.
-- ============================================================================

CREATE TABLE IF NOT EXISTS qc_job_approval (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    job_no                   TEXT NOT NULL UNIQUE,
    project_id               BIGINT NOT NULL REFERENCES project(id),
    target_type              TEXT NOT NULL CHECK (target_type IN ('Joint','Spool')),
    spool_code               CITEXT,
    weld_map_drawing_no      CITEXT,
    joint_no                 CITEXT,
    note                     TEXT,
    status                   TEXT NOT NULL DEFAULT 'Prepared'
                             CHECK (status IN ('Prepared','Approved','Rejected')),
    prepared_by              BIGINT NOT NULL REFERENCES app_user(id),
    prepared_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    approved_by              BIGINT REFERENCES app_user(id),
    approved_at              TIMESTAMPTZ,
    decision_note            TEXT,
    rule_version             TEXT,
    snapshot_json            JSONB NOT NULL DEFAULT '[]'::jsonb,
    updated_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT ck_qc_job_target CHECK (
        (target_type = 'Joint' AND spool_code IS NULL
            AND weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL)
        OR (target_type = 'Spool' AND spool_code IS NOT NULL
            AND weld_map_drawing_no IS NULL AND joint_no IS NULL)
    ),
    CONSTRAINT ck_qc_job_maker_checker CHECK (
        approved_by IS NULL OR approved_by <> prepared_by
    ),
    CONSTRAINT ck_qc_job_approved_evidence CHECK (
        status <> 'Approved' OR (
            approved_by IS NOT NULL AND approved_at IS NOT NULL
            AND rule_version IS NOT NULL AND jsonb_array_length(snapshot_json) > 0
        )
    )
);

CREATE INDEX IF NOT EXISTS idx_qc_job_project_status
    ON qc_job_approval (project_id, status, id DESC);
CREATE INDEX IF NOT EXISTS idx_qc_job_joint
    ON qc_job_approval (project_id, weld_map_drawing_no, joint_no, id DESC)
    WHERE target_type = 'Joint';
CREATE INDEX IF NOT EXISTS idx_qc_job_spool
    ON qc_job_approval (project_id, spool_code, id DESC)
    WHERE target_type = 'Spool';

-- Hai request duyệt đồng thời không thể cùng biến job thành Approved. Guard DB
-- chặn cả đường SQL tương lai tự duyệt hoặc sửa nội dung/snapshot sau khi chốt.
CREATE OR REPLACE FUNCTION wms_qc_job_guard_mutation()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'QC job approval history is append-only';
    END IF;
    IF NEW.job_no IS DISTINCT FROM OLD.job_no
       OR NEW.project_id IS DISTINCT FROM OLD.project_id
       OR NEW.target_type IS DISTINCT FROM OLD.target_type
       OR NEW.spool_code IS DISTINCT FROM OLD.spool_code
       OR NEW.weld_map_drawing_no IS DISTINCT FROM OLD.weld_map_drawing_no
       OR NEW.joint_no IS DISTINCT FROM OLD.joint_no
       OR NEW.note IS DISTINCT FROM OLD.note
       OR NEW.prepared_by IS DISTINCT FROM OLD.prepared_by
       OR NEW.prepared_at IS DISTINCT FROM OLD.prepared_at
       OR NEW.updated_at IS DISTINCT FROM OLD.updated_at
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'QC job identity and preparation are immutable';
    END IF;
    IF NEW.approved_by IS NOT NULL AND NEW.approved_by = OLD.prepared_by THEN
        RAISE EXCEPTION 'QC job maker-checker forbids self-approval';
    END IF;
    IF OLD.status = 'Approved' THEN
        IF NEW.* IS DISTINCT FROM OLD.* THEN
            RAISE EXCEPTION 'An approved QC job cannot be changed; create a new revision';
        END IF;
        RETURN NEW;
    END IF;
    IF OLD.status = 'Rejected' THEN
        IF NEW.* IS DISTINCT FROM OLD.* THEN
            RAISE EXCEPTION 'A rejected QC job cannot be changed; create a new revision';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.status = 'Approved' THEN
        IF NEW.approved_by IS NULL OR NEW.approved_at IS NULL
           OR NEW.decision_note IS NULL OR btrim(NEW.decision_note) = ''
           OR NEW.rule_version IS NULL OR jsonb_array_length(NEW.snapshot_json) = 0 THEN
            RAISE EXCEPTION 'QC job approval requires actor, time, reason, rule and non-empty snapshot';
        END IF;
    ELSIF NEW.status = 'Rejected' THEN
        IF NEW.approved_by IS NULL OR NEW.approved_at IS NULL
           OR NEW.decision_note IS NULL OR btrim(NEW.decision_note) = '' THEN
            RAISE EXCEPTION 'QC job rejection requires actor, time and reason';
        END IF;
    ELSIF NEW.status <> 'Prepared' THEN
        RAISE EXCEPTION 'Unknown QC job status';
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_job_immutable ON qc_job_approval;
CREATE TRIGGER trg_qc_job_immutable
    BEFORE UPDATE OR DELETE ON qc_job_approval
    FOR EACH ROW EXECUTE FUNCTION wms_qc_job_guard_mutation();
