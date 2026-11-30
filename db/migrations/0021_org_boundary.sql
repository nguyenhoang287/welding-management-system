-- Siết ranh giới tổ chức ở tầng dữ liệu. Ứng dụng đã lọc theo org_id, nhưng
-- foreign key cũ chỉ bảo đảm id tồn tại — một certificate của tổ chức A vẫn
-- có thể trỏ tới welder của tổ chức B nếu có code path bỏ sót phép kiểm tra.
--
-- Các khóa mới là NOT VALID: PostgreSQL vẫn kiểm tra MỌI insert/update sau khi
-- migration chạy, nhưng không thay đổi hay xoá dữ liệu lịch sử đang tồn tại.
-- Dữ liệu dev cũ có project_member lệch org do fixture API các phiên trước;
-- đó là hồ sơ cần rà soát, không phải thứ migration được phép đoán và sửa.

-- Khóa tổng hợp để PostgreSQL có thể tham chiếu (org_id, id). id vốn đã là
-- primary key nên các unique index này không thay đổi tính duy nhất của id.
CREATE UNIQUE INDEX IF NOT EXISTS uq_app_user_org_id_id
    ON app_user (org_id, id);
CREATE UNIQUE INDEX IF NOT EXISTS uq_project_org_id_id
    ON project (org_id, id);
CREATE UNIQUE INDEX IF NOT EXISTS uq_welder_org_id_id
    ON welder (org_id, id);
CREATE UNIQUE INDEX IF NOT EXISTS uq_certificate_org_id_id
    ON certificate (org_id, id);
CREATE UNIQUE INDEX IF NOT EXISTS uq_task_org_id_id
    ON task (org_id, id);

-- Số CCCD và số chứng chỉ là định danh trong MỘT tổ chức. Hai tổ chức có thể
-- trùng số mà không được phép đọc/sửa nhầm hồ sơ của nhau. Username đăng nhập
-- và code dự án vẫn giữ unique toàn hệ thống để URL/danh tính đăng nhập không
-- mơ hồ; chúng không nằm trong phạm vi migration này.
CREATE UNIQUE INDEX IF NOT EXISTS uq_welder_org_id_number
    ON welder (org_id, id_number)
    WHERE deleted_at IS NULL AND id_number IS NOT NULL AND id_number <> '';
CREATE UNIQUE INDEX IF NOT EXISTS uq_certificate_org_issuer
    ON certificate (org_id, issuer_cert_no)
    WHERE deleted_at IS NULL AND issuer_cert_no IS NOT NULL AND issuer_cert_no <> '';

DROP INDEX IF EXISTS idx_welder_idnumber;
DROP INDEX IF EXISTS idx_cert_issuer;

-- Phiên đăng nhập thuộc đúng tổ chức của tài khoản. Session bị lệch org đã bị
-- Resolve/Refresh từ chối; constraint mới ngăn việc tạo lại lỗi tương tự.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_auth_session_org_user'
          AND conrelid = 'auth_session'::regclass
    ) THEN
        ALTER TABLE auth_session
            ADD CONSTRAINT fk_auth_session_org_user
            FOREIGN KEY (org_id, user_id) REFERENCES app_user (org_id, id)
            NOT VALID;
    END IF;
END $$;

-- Con người và dự án của một membership phải thuộc cùng tổ chức.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_project_member_org_user'
          AND conrelid = 'project_member'::regclass
    ) THEN
        ALTER TABLE project_member
            ADD CONSTRAINT fk_project_member_org_user
            FOREIGN KEY (org_id, user_id) REFERENCES app_user (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_project_member_org_project'
          AND conrelid = 'project_member'::regclass
    ) THEN
        ALTER TABLE project_member
            ADD CONSTRAINT fk_project_member_org_project
            FOREIGN KEY (org_id, project_id) REFERENCES project (org_id, id)
            NOT VALID;
    END IF;
END $$;

-- Hồ sơ chứng chỉ, file đính kèm, việc làm, lịch vắng, đào tạo và thông báo
-- không được trỏ sang welder/certificate/task của tổ chức khác.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_certificate_org_welder'
          AND conrelid = 'certificate'::regclass
    ) THEN
        ALTER TABLE certificate
            ADD CONSTRAINT fk_certificate_org_welder
            FOREIGN KEY (org_id, welder_id) REFERENCES welder (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_certificate_org_superseded'
          AND conrelid = 'certificate'::regclass
    ) THEN
        ALTER TABLE certificate
            ADD CONSTRAINT fk_certificate_org_superseded
            FOREIGN KEY (org_id, superseded_by) REFERENCES certificate (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_attachment_org_welder'
          AND conrelid = 'attachment'::regclass
    ) THEN
        ALTER TABLE attachment
            ADD CONSTRAINT fk_attachment_org_welder
            FOREIGN KEY (org_id, welder_id) REFERENCES welder (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_attachment_org_certificate'
          AND conrelid = 'attachment'::regclass
    ) THEN
        ALTER TABLE attachment
            ADD CONSTRAINT fk_attachment_org_certificate
            FOREIGN KEY (org_id, certificate_id) REFERENCES certificate (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_employment_org_welder'
          AND conrelid = 'welder_employment'::regclass
    ) THEN
        ALTER TABLE welder_employment
            ADD CONSTRAINT fk_employment_org_welder
            FOREIGN KEY (org_id, welder_id) REFERENCES welder (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_availability_org_welder'
          AND conrelid = 'availability_block'::regclass
    ) THEN
        ALTER TABLE availability_block
            ADD CONSTRAINT fk_availability_org_welder
            FOREIGN KEY (org_id, welder_id) REFERENCES welder (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_training_org_welder'
          AND conrelid = 'training_record'::regclass
    ) THEN
        ALTER TABLE training_record
            ADD CONSTRAINT fk_training_org_welder
            FOREIGN KEY (org_id, welder_id) REFERENCES welder (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_notification_org_welder'
          AND conrelid = 'notification_history'::regclass
    ) THEN
        ALTER TABLE notification_history
            ADD CONSTRAINT fk_notification_org_welder
            FOREIGN KEY (org_id, welder_id) REFERENCES welder (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_notification_org_certificate'
          AND conrelid = 'notification_history'::regclass
    ) THEN
        ALTER TABLE notification_history
            ADD CONSTRAINT fk_notification_org_certificate
            FOREIGN KEY (org_id, cert_id) REFERENCES certificate (org_id, id)
            NOT VALID;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'fk_notification_org_task'
          AND conrelid = 'notification_history'::regclass
    ) THEN
        ALTER TABLE notification_history
            ADD CONSTRAINT fk_notification_org_task
            FOREIGN KEY (org_id, task_id) REFERENCES task (org_id, id)
            NOT VALID;
    END IF;
END $$;

-- Query đọc theo tổ chức và change feed không còn quét toàn bảng trước khi lọc.
CREATE INDEX IF NOT EXISTS idx_welder_org_updated ON welder (org_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_certificate_org_updated ON certificate (org_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_employment_org_updated ON welder_employment (org_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_availability_org_updated ON availability_block (org_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_training_org_updated ON training_record (org_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_task_org_updated ON task (org_id, updated_at, id);
CREATE INDEX IF NOT EXISTS idx_attachment_org_updated ON attachment (org_id, updated_at, id);
