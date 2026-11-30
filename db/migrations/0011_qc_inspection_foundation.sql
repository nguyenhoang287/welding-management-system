-- ============================================================================
--  WMS — migration 0011: nền dữ liệu QC theo mối hàn (vertical slice đầu tiên)
--  Hệ thống quản lý dự án hàn
--
--  VÌ SAO CÓ MIGRATION NÀY:
--  Pipeline sáu bước trả lời "mối hàn đang ở đâu"; bảng dưới đây trả lời
--  "ai kiểm tra, báo cáo nào, lỗi gì, ai sửa, kiểm tra lại ra sao, đang bị
--  chặn không". Đây là LỚP BẰNG CHỨNG, không phải nguồn trạng thái pipeline
--  thứ hai: không cột current_stage, không suy dẫn sáu bước ở đây.
--
--  ĐỊNH DANH:
--  Mọi hồ sơ gắn (project_id, weld_map_drawing_no, joint_no), KHÔNG gắn
--  weld_map_row.id. Weld map nhập lại theo batch nên id đổi; natural key sống
--  qua mọi lần import. Hai cột định danh là CITEXT như joint_stage_event (0008).
--
--  MÔ HÌNH A — APPEND-ONLY:
--  Không version, không deleted_at, không UPDATE/DELETE từ API. Kết quả là
--  fact riêng; sửa sai = thêm attempt/result đúng. Release là event trỏ tới
--  hold đã mở, không sửa dòng hold. Lỗi UNIQUE chỉ xảy ra với dữ liệu sai và
--  phải được service kiểm tra trước (đặc biệt report_no).
--
--  QUY TẮC:
--  - KHÔNG BEGIN;/COMMIT;. Runner tự bọc transaction.
--  - IF NOT EXISTS ở mọi CREATE; seed/trigger dùng guard idempotent.
--  - Không sửa migration đã áp; file này là hồ sơ mới.
-- ============================================================================

-- Hồ sơ kiểm tra: request_id là mã nội bộ do server sinh, còn request_no là
-- mã khách/nhà thầu tùy chọn. result_inspection_id trỏ tới fact kết quả;
-- NULL nghĩa là request chưa có kết quả. repair_id ghi lượt sửa đang chờ
-- kiểm tra lại (nếu có), suy dẫn từ dữ liệu chứ không phải trạng thái tự khai.
CREATE TABLE IF NOT EXISTS qc_inspection (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id               TEXT NOT NULL UNIQUE,
    project_id               BIGINT NOT NULL REFERENCES project(id),
    weld_map_drawing_no      CITEXT NOT NULL,
    joint_no                 CITEXT NOT NULL,
    method                   TEXT NOT NULL CHECK (method IN ('FitUp','VT','RT','UT','MT','PT','PMI','PWHT')),
    request_date             DATE NOT NULL,
    request_no               TEXT,
    coverage_percent         NUMERIC(6,2) CHECK (coverage_percent IS NULL OR coverage_percent BETWEEN 0 AND 100),
    result_inspection_id     BIGINT,
    repair_id                BIGINT,
    notes                    TEXT,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by               BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_qc_inspection_project_created
    ON qc_inspection (project_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_qc_inspection_joint
    ON qc_inspection (project_id, weld_map_drawing_no, joint_no, id);
CREATE INDEX IF NOT EXISTS idx_qc_inspection_request_no
    ON qc_inspection (project_id, request_no) WHERE request_no IS NOT NULL AND request_no <> '';

-- Kết quả kiểm tra là fact append-only. Mỗi request tối đa MỘT kết quả; muốn
-- kiểm tra lại thì tạo request mới có reexamines_repair_id. Accept bắt buộc số
-- báo cáo + tiêu chí/câu tiêu chuẩn ngay tại DB, không chỉ ở UI.
CREATE TABLE IF NOT EXISTS qc_inspection_result (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    inspection_id            BIGINT NOT NULL UNIQUE REFERENCES qc_inspection(id),
    project_id               BIGINT NOT NULL REFERENCES project(id),
    weld_map_drawing_no      CITEXT NOT NULL,
    joint_no                 CITEXT NOT NULL,
    inspection_date          DATE NOT NULL,
    report_no                TEXT,
    acceptance_standard      TEXT,
    acceptance_clause        TEXT,
    result                   TEXT NOT NULL CHECK (result IN ('Pending','Accept','Reject','Repair','Rework')),
    inspector                TEXT,
    notes                    TEXT,
    reexamines_repair_id     BIGINT,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by               BIGINT REFERENCES app_user(id),
    CONSTRAINT ck_qc_result_accept_evidence CHECK (
        result <> 'Accept' OR (
            report_no IS NOT NULL AND btrim(report_no) <> ''
            AND acceptance_standard IS NOT NULL AND btrim(acceptance_standard) <> ''
            AND acceptance_clause IS NOT NULL AND btrim(acceptance_clause) <> ''
        )
    )
);

CREATE INDEX IF NOT EXISTS idx_qc_inspection_result_project_created
    ON qc_inspection_result (project_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_qc_inspection_result_joint
    ON qc_inspection_result (project_id, weld_map_drawing_no, joint_no, id);
CREATE INDEX IF NOT EXISTS idx_qc_inspection_result_report
    ON qc_inspection_result (project_id, report_no) WHERE report_no IS NOT NULL AND report_no <> '';

-- Nhiều lỗi cho MỘT kết quả. Tách dòng để số lỗi và chiều dài lỗi không bị
-- trộn vào một chuỗi. Không ép mọi method cũng có chiều dài.
CREATE TABLE IF NOT EXISTS qc_inspection_defect (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    inspection_id            BIGINT NOT NULL REFERENCES qc_inspection_result(id),
    project_id               BIGINT NOT NULL REFERENCES project(id),
    defect_type              TEXT NOT NULL CHECK (defect_type IS NOT NULL AND btrim(defect_type) <> ''),
    location                 TEXT NOT NULL CHECK (location IS NOT NULL AND btrim(location) <> ''),
    size                     NUMERIC(18,3) CHECK (size IS NULL OR size >= 0),
    length                   NUMERIC(18,3) CHECK (length IS NULL OR length >= 0),
    unit                     TEXT,
    notes                    TEXT,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by               BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_qc_inspection_defect_inspection
    ON qc_inspection_defect (inspection_id, id);
CREATE INDEX IF NOT EXISTS idx_qc_inspection_defect_project_created
    ON qc_inspection_defect (project_id, created_at, id);

-- Lượt sửa: chỉ mở từ kết quả chưa Accept. Welder/WPS/certificate tùy chọn;
-- chưa tự suy đoán khớp vùng năng lực — việc đó là gate QC-2 sau này.
CREATE TABLE IF NOT EXISTS qc_repair (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    inspection_id            BIGINT NOT NULL UNIQUE REFERENCES qc_inspection_result(id),
    project_id               BIGINT NOT NULL REFERENCES project(id),
    weld_map_drawing_no      CITEXT NOT NULL,
    joint_no                 CITEXT NOT NULL,
    repair_date              DATE NOT NULL,
    welder_id                BIGINT REFERENCES welder(id),
    wps_revision_id          BIGINT REFERENCES wps_revision(id),
    certificate_id           BIGINT REFERENCES certificate(id),
    required_reexam_method   TEXT NOT NULL CHECK (required_reexam_method IN ('FitUp','VT','RT','UT','MT','PT','PMI','PWHT')),
    reexam_inspection_id     BIGINT,
    notes                    TEXT,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by               BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_qc_repair_joint
    ON qc_repair (project_id, weld_map_drawing_no, joint_no, id);
CREATE INDEX IF NOT EXISTS idx_qc_repair_project_created
    ON qc_repair (project_id, created_at, id);

-- Hold/release: mỗi hành động là một event. Set mang target; release mang
-- hold_id trỏ về event set. Chặn trên spool có hiệu lực cho mọi joint cùng
-- spool; summary của joint đếm cả hold joint trực tiếp lẫn hold spool.
CREATE TABLE IF NOT EXISTS qc_hold_event (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id               BIGINT NOT NULL REFERENCES project(id),
    target_type              TEXT NOT NULL CHECK (target_type IN ('Spool','Joint')),
    spool_code               CITEXT,
    weld_map_drawing_no      CITEXT,
    joint_no                 CITEXT,
    hold_id                  BIGINT REFERENCES qc_hold_event(id),
    action                   TEXT NOT NULL CHECK (action IN ('Set','Release')),
    reason                   TEXT NOT NULL CHECK (reason IS NOT NULL AND btrim(reason) <> ''),
    actor_id                 BIGINT REFERENCES app_user(id),
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT ck_qc_hold_set CHECK (
        action <> 'Set' OR (
            reason IS NOT NULL AND btrim(reason) <> ''
            AND hold_id IS NULL
            AND ((target_type = 'Spool' AND spool_code IS NOT NULL AND btrim(spool_code::text) <> ''
                  AND weld_map_drawing_no IS NULL AND joint_no IS NULL)
                 OR (target_type = 'Joint' AND spool_code IS NULL
                     AND weld_map_drawing_no IS NOT NULL AND btrim(weld_map_drawing_no::text) <> ''
                     AND joint_no IS NOT NULL AND btrim(joint_no::text) <> ''))
        )
    ),
    CONSTRAINT ck_qc_hold_release CHECK (
        action <> 'Release' OR (hold_id IS NOT NULL AND spool_code IS NULL
            AND weld_map_drawing_no IS NULL AND joint_no IS NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_qc_hold_project_created
    ON qc_hold_event (project_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_qc_hold_spool
    ON qc_hold_event (project_id, spool_code, id) WHERE target_type = 'Spool' AND spool_code IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_qc_hold_joint
    ON qc_hold_event (project_id, weld_map_drawing_no, joint_no, id)
    WHERE target_type = 'Joint' AND weld_map_drawing_no IS NOT NULL AND joint_no IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_qc_hold_reference
    ON qc_hold_event (hold_id) WHERE hold_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_qc_hold_one_release
    ON qc_hold_event (hold_id) WHERE action = 'Release';

-- FK vòng được gắn SAU khi mọi bảng đã tồn tại; guard để chạy lại an toàn.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'fk_qc_inspection_result_link'
    ) THEN
        ALTER TABLE qc_inspection
            ADD CONSTRAINT fk_qc_inspection_result_link
            FOREIGN KEY (result_inspection_id) REFERENCES qc_inspection_result(id);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'fk_qc_inspection_repair_link'
    ) THEN
        ALTER TABLE qc_inspection
            ADD CONSTRAINT fk_qc_inspection_repair_link
            FOREIGN KEY (repair_id) REFERENCES qc_repair(id);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'fk_qc_result_repair_link'
    ) THEN
        ALTER TABLE qc_inspection_result
            ADD CONSTRAINT fk_qc_result_repair_link
            FOREIGN KEY (reexamines_repair_id) REFERENCES qc_repair(id);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'fk_qc_repair_reexam_link'
    ) THEN
        ALTER TABLE qc_repair
            ADD CONSTRAINT fk_qc_repair_reexam_link
            FOREIGN KEY (reexam_inspection_id) REFERENCES qc_inspection(id);
    END IF;
END
$$;

-- Rào cuối cùng: result/repair/reexam phải cùng project + natural key với
-- request gốc. Service đã kiểm tra; trigger này chặn cả đường ghi SQL tương lai
-- và làm cho import weld map lại không thể đổi ngầm chủ thể hồ sơ.
CREATE OR REPLACE FUNCTION wms_qc_guard_same_joint()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    parent_project BIGINT;
    parent_drawing CITEXT;
    parent_joint CITEXT;
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection_result' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection WHERE id = NEW.inspection_id;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection_result WHERE id = NEW.inspection_id;
    ELSIF TG_TABLE_NAME = 'qc_inspection_defect' THEN
        SELECT project_id, weld_map_drawing_no, joint_no
        INTO parent_project, parent_drawing, parent_joint
        FROM qc_inspection_result WHERE id = NEW.inspection_id;
    END IF;

    IF parent_project IS DISTINCT FROM NEW.project_id
       OR parent_drawing IS DISTINCT FROM NEW.weld_map_drawing_no
       OR parent_joint IS DISTINCT FROM NEW.joint_no THEN
        RAISE EXCEPTION 'QC child record must have the same project and weld-map natural key as its parent';
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_result_same_joint ON qc_inspection_result;
CREATE TRIGGER trg_qc_result_same_joint
    BEFORE INSERT ON qc_inspection_result
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_same_joint();

DROP TRIGGER IF EXISTS trg_qc_defect_same_joint ON qc_inspection_defect;
CREATE TRIGGER trg_qc_defect_same_joint
    BEFORE INSERT ON qc_inspection_defect
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_same_joint();

DROP TRIGGER IF EXISTS trg_qc_repair_same_joint ON qc_repair;
CREATE TRIGGER trg_qc_repair_same_joint
    BEFORE INSERT ON qc_repair
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_same_joint();

-- Request mới chỉ được gắn vào repair CÙNG mối hàn, và repair chỉ được gắn
-- reexam CÙNG mối hàn. Không có FK cascade: xoá hồ sơ QC đã sống bị chặn.
CREATE OR REPLACE FUNCTION wms_qc_guard_repair_links()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    repair_project BIGINT;
    repair_drawing CITEXT;
    repair_joint CITEXT;
    reexam_project BIGINT;
    reexam_drawing CITEXT;
    reexam_joint CITEXT;
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection' THEN
        IF NEW.repair_id IS NOT NULL THEN
            SELECT project_id, weld_map_drawing_no, joint_no
            INTO repair_project, repair_drawing, repair_joint
            FROM qc_repair WHERE id = NEW.repair_id;
            IF repair_project IS DISTINCT FROM NEW.project_id
               OR repair_drawing IS DISTINCT FROM NEW.weld_map_drawing_no
               OR repair_joint IS DISTINCT FROM NEW.joint_no THEN
                RAISE EXCEPTION 'Re-exam inspection must name the same joint as its repair';
            END IF;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        IF NEW.reexam_inspection_id IS NOT NULL THEN
            SELECT project_id, weld_map_drawing_no, joint_no
            INTO reexam_project, reexam_drawing, reexam_joint
            FROM qc_inspection WHERE id = NEW.reexam_inspection_id;
            IF reexam_project IS DISTINCT FROM NEW.project_id
               OR reexam_drawing IS DISTINCT FROM NEW.weld_map_drawing_no
               OR reexam_joint IS DISTINCT FROM NEW.joint_no THEN
                RAISE EXCEPTION 'Repair re-exam link must name the same joint as the repair';
            END IF;
        END IF;
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_inspection_repair_same_joint ON qc_inspection;
CREATE TRIGGER trg_qc_inspection_repair_same_joint
    BEFORE INSERT ON qc_inspection
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_repair_links();

DROP TRIGGER IF EXISTS trg_qc_repair_reexam_same_joint ON qc_repair;
CREATE TRIGGER trg_qc_repair_reexam_same_joint
    BEFORE INSERT ON qc_repair
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_repair_links();

-- Release phải trỏ đúng event Set cùng dự án và chưa từng được release.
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

DROP TRIGGER IF EXISTS trg_qc_hold_release_guard ON qc_hold_event;
CREATE TRIGGER trg_qc_hold_release_guard
    BEFORE INSERT ON qc_hold_event
    FOR EACH ROW EXECUTE FUNCTION wms_qc_guard_hold_release();

-- Hồ sơ QC là lịch sử: chặn UPDATE/DELETE các cột fact. Ba cột liên kết suy
-- dẫn (request.result_inspection_id/repair_id, repair.reexam_inspection_id)
-- được phép đi từ NULL sang giá trị đúng trong CÙNG transaction ghi fact; không
-- đường sửa nào được phép thay nội dung, người ghi hay mốc thời gian.
CREATE OR REPLACE FUNCTION wms_qc_reject_mutation()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_TABLE_NAME = 'qc_inspection' THEN
        IF NEW.* IS DISTINCT FROM OLD.*
           AND NEW.request_id = OLD.request_id
           AND NEW.project_id = OLD.project_id
           AND NEW.weld_map_drawing_no = OLD.weld_map_drawing_no
           AND NEW.joint_no = OLD.joint_no
           AND NEW.method = OLD.method
           AND NEW.request_date = OLD.request_date
           AND NEW.request_no = OLD.request_no
           AND NEW.coverage_percent = OLD.coverage_percent
           AND NEW.notes = OLD.notes
           AND NEW.created_at = OLD.created_at
           AND NEW.created_by = OLD.created_by
           AND OLD.result_inspection_id IS NULL
           AND OLD.repair_id IS NULL
           AND NEW.result_inspection_id IS NOT DISTINCT FROM OLD.result_inspection_id
           AND NEW.repair_id IS NOT DISTINCT FROM OLD.repair_id
           AND (OLD.result_inspection_id IS NOT NULL OR OLD.repair_id IS NOT NULL) THEN
            RETURN NEW;
        END IF;
    ELSIF TG_TABLE_NAME = 'qc_repair' THEN
        IF NEW.* IS DISTINCT FROM OLD.*
           AND NEW.inspection_id = OLD.inspection_id
           AND NEW.project_id = OLD.project_id
           AND NEW.weld_map_drawing_no = OLD.weld_map_drawing_no
           AND NEW.joint_no = OLD.joint_no
           AND NEW.repair_date = OLD.repair_date
           AND NEW.welder_id = OLD.welder_id
           AND NEW.wps_revision_id = OLD.wps_revision_id
           AND NEW.certificate_id = OLD.certificate_id
           AND NEW.required_reexam_method = OLD.required_reexam_method
           AND NEW.notes = OLD.notes
           AND NEW.created_at = OLD.created_at
           AND NEW.created_by = OLD.created_by
           AND OLD.reexam_inspection_id IS NULL
           AND NEW.reexam_inspection_id IS NOT NULL THEN
            RETURN NEW;
        END IF;
    END IF;

    RAISE EXCEPTION 'QC history is append-only; table % cannot be updated or deleted', TG_TABLE_NAME;
END
$$;

DROP TRIGGER IF EXISTS trg_qc_inspection_immutable ON qc_inspection;
CREATE TRIGGER trg_qc_inspection_immutable
    BEFORE UPDATE OR DELETE ON qc_inspection
    FOR EACH ROW EXECUTE FUNCTION wms_qc_reject_mutation();

DROP TRIGGER IF EXISTS trg_qc_result_immutable ON qc_inspection_result;
CREATE TRIGGER trg_qc_result_immutable
    BEFORE UPDATE OR DELETE ON qc_inspection_result
    FOR EACH ROW EXECUTE FUNCTION wms_qc_reject_mutation();

DROP TRIGGER IF EXISTS trg_qc_defect_immutable ON qc_inspection_defect;
CREATE TRIGGER trg_qc_defect_immutable
    BEFORE UPDATE OR DELETE ON qc_inspection_defect
    FOR EACH ROW EXECUTE FUNCTION wms_qc_reject_mutation();

DROP TRIGGER IF EXISTS trg_qc_repair_immutable ON qc_repair;
CREATE TRIGGER trg_qc_repair_immutable
    BEFORE UPDATE OR DELETE ON qc_repair
    FOR EACH ROW EXECUTE FUNCTION wms_qc_reject_mutation();

DROP TRIGGER IF EXISTS trg_qc_hold_immutable ON qc_hold_event;
CREATE TRIGGER trg_qc_hold_immutable
    BEFORE UPDATE OR DELETE ON qc_hold_event
    FOR EACH ROW EXECUTE FUNCTION wms_qc_reject_mutation();
