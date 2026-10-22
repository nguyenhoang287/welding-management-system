-- ============================================================================
--  WMS — PostgreSQL schema (Wave 0)
--  Hệ thống quản lý thợ hàn & dự án hàn — multi-user, server-first, 1 database
--
--  Nguồn:
--   - Schema SQLite cũ (WMS/native/src/WMS.Infrastructure/Storage/*Ddl.cs)
--   - 9 bảng mới: docs/plan-platform-v2-2026-09-29.md §2.4
--   - Quy tắc dịch: docs/plan-rebuild-wms-platform-2026-10-22.md §3.1
--   - Hợp đồng API (đã chốt): docs/api-contract.md §1.2, §1.5, §4.3, §7.3
--
--  Yêu cầu: PostgreSQL 15+ (đã kiểm tra cú pháp cho 15/16).
--  Chạy:  psql -d wms -f db/schema.sql
--
--  ---------------------------------------------------------------------
--  HAI MÔ HÌNH GHI (api-contract §1.2) — đây là trục của schema này
--  ---------------------------------------------------------------------
--  Mô hình A — APPEND-ONLY: chỉ POST, sửa một sự kiện đã xảy ra = thêm dòng
--  mới. KHÔNG có `version`, KHÔNG bao giờ 409, KHÔNG xoá mềm.
--    weld_event, ndt_result, quality_event, item_activity, export_log,
--    qac_import_batch, qac_source_row, weld_map_row,
--    + audit_log, notification_history (log), material_issue (ETL-only),
--    + wps_file (metadata file bất biến sau upload), milestone (API chỉ GET)
--
--  Mô hình B — VERSION-CHECKED: mọi lệnh ghi mang `version`; lệch ⇒ 409;
--  xoá là XOÁ MỀM (deleted_at/deleted_by) để còn truy vết (api-contract Q13).
--    welder, certificate, assignment, register_entry, supplier,
--    welder_employment, availability_block, training_record, attachment,
--    item, drawing, item_drawing, material_item, material_allocation,
--    permit, toolbox_talk, hse_event, itp_document, itp_line, itp_signoff,
--    task, project, punch_item, wps_document, wps_revision
--
--  Bảng TRA CỨU (gốc phân tầng): app_user, org, project. app_user và project
--  mang org_id (một tài khoản / một dự án thuộc một tổ chức); org là gốc
--  nên không mang. Bảng HẠ TẦNG (api-contract §7.3): idempotency_record,
--  push_subscription — không dùng `version`, chỉ có created_at/created_by.
--
--  ---------------------------------------------------------------------
--  CÁC QUY TẮC DỊCH ĐÃ ÁP DỤNG (đồng nhất cho mọi bảng)
--  ---------------------------------------------------------------------
--  1. Giữ nguyên tên bảng / tên cột của schema cũ ⇒ ánh xạ dữ liệu từ hệ cũ
--     và từ WMS.Domain là hiển nhiên, không cần bảng tra cứu tên.
--  2. Khóa chính: id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY
--     (SQLite INTEGER PK đã là 64-bit; Postgres INTEGER thì không).
--  3. Cột chung cho mọi bảng nghiệp vụ:
--       created_at / created_by / updated_at / updated_by
--     và `version` **chỉ trên mô hình B** (cơ chế xung đột duy nhất:
--     UPDATE ... WHERE id=? AND version=? ⇒ 0 dòng ⇒ 409).
--  4. Bảng cấp công ty (từ welders.db)  → org_id  BIGINT NOT NULL REFERENCES org(id)
--  5. Bảng cấp dự án (từ project.db + 9 bảng mới) → project_id BIGINT NOT NULL
--     REFERENCES project(id)
--  5b. RANH GIỚI TỔ CHỨC: org_id cũng gắn vào `app_user` và `project`. Một tổ
--     chức là ranh giới dữ liệu duy nhất; thiếu org_id ở đây thì không truy
--     vấn được "dữ liệu của tổ chức X" cho cả bảng công ty lẫn bảng dự án.
--  5c. VÒNG LẶP FK: org.created_by → app_user, mà app_user.org_id → org.
--     Postgres không cho giải quyết bằng hai CREATE TABLE liên tiếp ⇒ org
--     tạo trước (created_by/updated_by khai báo trần), rồi gắn FK bằng
--     DO block idempotent ngay sau app_user.
--  6. FK THẬT cho mọi tham chiếu. 5 cột cũ cố ý không có FK (vì trỏ sang
--     file SQLite khác) nay trỏ cùng DB ⇒ bắt buộc có FK:
--       register_entry.cert_id   → certificate(id)
--       weld_event.cert_id        → certificate(id)
--       assignment.welder_id      → welder(id)
--       quality_event.welder_id   → welder(id)
--       material_issue.supplier_id→ supplier(id)
--  7. 3 bảng tra cứu đặt trước: org → app_user → project.
--  8. SQLite không có COLLATE NOCASE ⇒ dùng citext cho các cột có index
--     NOCASE (xem README §6). Giữ nguyên ngữ nghĩa so khớp, không đổi.
--  9. Ngày thuần → DATE; thời gian có giờ → TIMESTAMPTZ; số thực → NUMERIC.
-- 10. CHECK giữ nguyên tập giá trị enum của DDL cũ, KHÔNG tạo PostgreSQL
--     ENUM type (để sửa nhanh khi nghiệp vụ đổi).
-- 11. Mọi index của DDL cũ được chuyển sang, giữ tên index. Partial unique
--     index giữ nguyên (vd: 1 revision 'Approved' mỗi WPS).
-- 12. `continuity` — bảng di sản không có reader/writer production ⇒ KHÔNG mang sang.
-- 13. `native_operation` / `native_migration` — journal 2 tầng SQLite, không mang sang.
-- 14. `notification_history` giữ nguyên mọi cột tham chiếu cũ, thêm org_id + sent_by.
-- 15. Thứ tự tạo bảng tôn trọng FK.
-- 16. `audit_log` master + project → GỘP thành MỘT bảng cấp tổ chức,
--     project_id NULL = sự kiện cấp công ty; thêm actor_id (multi-user phải biết AI).
--
--  ---------------------------------------------------------------------
--  HAI QUY TẮC DỊCH "PHẠM VI" (đọc README §4 — đây là phần dễ sai nhất)
--  ---------------------------------------------------------------------
--  A) UNIQUE của hệ cũ nằm trong project.db ⇒ mang ý nghĩa "trong 1 dự án".
--     Nay mọi dự án chung 1 DB ⇒ khóa unique phải có project_id:
--       assignment   : UNIQUE(welder_id)                  → UNIQUE(project_id, welder_id)
--       quality_event: UNIQUE(welder_id,joint_ref,...)    → UNIQUE(project_id, welder_id, ...)
--       item         : UNIQUE(code)  (idx_item_code)      → UNIQUE(project_id, code)
--       drawing      : UNIQUE(number,revision)             → UNIQUE(project_id, number, revision)
--       ndt_result   : UNIQUE(report_no) (partial)        → UNIQUE(project_id, report_no) (partial)
--       material_item: UNIQUE(heat_no)                    → UNIQUE(project_id, heat_no)
--       permit       : UNIQUE(permit_no)                  → UNIQUE(project_id, permit_no)
--     (UNIQUE nào đã dựa trên cột project-scoped thì giữ nguyên: register_entry,
--      item_drawing, qac_source_row, itp_signoff, material_allocation, wps_revision.)
--
--  B) Index của bảng cấp dự án được PREFIX bằng project_id khi cột dẫn đầu
--     không tự đã project-scoped — để truy vấn theo dự án không phải quét
--     toàn bảng. Index đã dẫn bằng khóa chính project-scoped thì giữ nguyên.
--
--  C) Mô hình B có xoá mềm ⇒ mọi UNIQUE của bảng mô hình B phải là PARTIAL
--     theo `deleted_at IS NULL`, nếu không thì một dòng đã xoá mềm vẫn
--     chiếm mã của nó và không tạo lại được (xem README §5).
--
--  ---------------------------------------------------------------------
--  IDEMPOTENT: chạy lại file này nhiều lần vẫn an toàn (IF NOT EXISTS).
--  LƯU Ý: CREATE TABLE IF NOT EXISTS BỎ QUA bảng đã tồn tại ⇒ nếu bảng có
--  shape khác, lệnh này KHÔNG sửa. Sửa shape = migration, không phải schema.sql.
-- ============================================================================

-- citext phải được enable TRƯỚC khi bất kỳ cột citext nào được khai báo.
-- citext so khớp không phụ thuộc collation của DB ⇒ thay thế đúng nghĩa cho
-- SQLite COLLATE NOCASE (NOCASE của SQLite cũng không phụ thuộc locale).
CREATE EXTENSION IF NOT EXISTS citext;


-- ============================================================================
--  PHẦN 0 — BẢNG TRA CỨU (không có project_id; chúng LÀ gốc phân tầng)
--  THỨ TỰ: org → app_user → project.
--  org phải ĐỨNG ĐẦU vì cả app_user lẫn project đều mang org_id.
-- ============================================================================

-- org: gốc phân tầng dữ liệu cấp công ty (đa tổ chức). Rẻ lúc đầu, đắt sau —
-- plan-platform-v2 §7.7 đã cảnh báo. Mọi bảng cấp công ty mang org_id.
-- created_by/updated_by của org trỏ tới app_user, mà app_user lại trỏ tới org
-- (org_id) ⇒ VÒNG LẶP FK. Postgres không cho giải quyết vòng lặp bằng hai
-- CREATE TABLE liên tiếp ⇒ tạo org trước, rồi gắn 2 FK đó sau bằng DO block
-- (idempotent — chạy lại script không báo lỗi).
CREATE TABLE IF NOT EXISTS org (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code       citext NOT NULL,
    name       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT,
    version    INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_org_code ON org (code);

-- app_user: thay thế "app_user cục bộ" của app cũ (plan §2: "Thay bằng danh
-- tính server-side"). MỘT tài khoản thuộc MỘT tổ chức ⇒ org_id NOT NULL.
-- password_hash NULLABLE: khi chuyển sang OIDC, tài khoản được tạo từ nhà
-- cung cấp danh tính nên KHÔNG có mật khẩu cục bộ. Chỉ tài khoản cục bộ mới
-- có hash; tài khoản OIDC để NULL.
-- windows_sid/upn/oidc_subject: định danh hệ thống ngoài để map identity
-- Windows và OIDC (api-contract §7.3).
CREATE TABLE IF NOT EXISTS app_user (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id          BIGINT NOT NULL REFERENCES org(id),
    username        citext NOT NULL,
    display_name    TEXT NOT NULL,
    role            TEXT NOT NULL CHECK (role IN ('Admin', 'Operator')),
    password_hash   TEXT,
    is_active       BOOLEAN NOT NULL DEFAULT TRUE,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until    TIMESTAMPTZ,
    last_login_at   TIMESTAMPTZ,
    windows_sid     TEXT,
    upn             TEXT,
    oidc_subject   TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id),
    version         INTEGER NOT NULL DEFAULT 1
);

-- username là danh tính đăng nhập và phải duy nhất KHÔNG phân biệt hoa/thường
-- ("Anh" và "anh" không được là 2 tài khoản) ⇒ citext thay cho COLLATE NOCASE.
CREATE UNIQUE INDEX IF NOT EXISTS idx_app_user_username ON app_user (username);
CREATE INDEX IF NOT EXISTS idx_app_user_active ON app_user (is_active);
-- oidc_subject là khoá định danh của issuer ⇒ duy nhất khi có mặt.
CREATE UNIQUE INDEX IF NOT EXISTS idx_app_user_oidc_subject
    ON app_user (oidc_subject) WHERE oidc_subject IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_app_user_windows_sid ON app_user (windows_sid);
-- Truy vấn "user của tổ chức nào" — không có index này thì phân quyền theo
-- org phải quét toàn bảng.
CREATE INDEX IF NOT EXISTS idx_app_user_org ON app_user (org_id);

-- Gắn 2 FK còn thiếu của org sau khi app_user đã tồn tại (xoá vòng lặp FK).
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint
                   WHERE conname = 'fk_org_created_by' AND conrelid = 'org'::regclass) THEN
        ALTER TABLE org ADD CONSTRAINT fk_org_created_by
            FOREIGN KEY (created_by) REFERENCES app_user(id);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint
                   WHERE conname = 'fk_org_updated_by' AND conrelid = 'org'::regclass) THEN
        ALTER TABLE org ADD CONSTRAINT fk_org_updated_by
            FOREIGN KEY (updated_by) REFERENCES app_user(id);
    END IF;
END
$$;

-- project: gốc phân tầng dữ liệu cấp dự án. Mọi bảng cấp dự án mang project_id.
-- MỘT dự án thuộc MỘT tổ chức ⇒ org_id NOT NULL: đây là ranh giới dữ liệu
-- duy nhất, thiếu nó thì không truy vấn được "dữ liệu của tổ chức X" cho cả
-- bảng cấp công ty lẫn bảng cấp dự án.
-- Các khối JSONB là nội dung project.json của app cũ:
--   qac_settings   ← "qacSettings"   (QacProjectSettings, có kiểu)
--   form_templates ← "formTemplates" (FormTemplateSettings, có kiểu)
--   weld_map       ← "weldMap" (Extra) + "weldMapRev" để trong cùng khối
--   register_template ← "registerTemplate" (Extra)
--   branding       ← branding.json (file riêng ở app cũ) — nay nằm trong DB
--   rev            ← "rev" (Extra) — bộ đếm revision export của register
-- Mặc định JSONB rỗng '{}' thay vì NULL: đọc 1 khối không cần phân nhánh NULL.
-- project thuộc MÔ HÌNH B (api-contract §1.2) ⇒ có version + xoá mềm.
CREATE TABLE IF NOT EXISTS project (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id            BIGINT NOT NULL REFERENCES org(id),
    code              citext NOT NULL,
    name              TEXT NOT NULL DEFAULT '',
    client            TEXT NOT NULL DEFAULT '',
    location          TEXT NOT NULL DEFAULT '',
    site              TEXT NOT NULL DEFAULT '',
    id_prefix         TEXT NOT NULL DEFAULT '',
    id_width          INTEGER NOT NULL DEFAULT 4,
    cert_no_prefix    TEXT NOT NULL DEFAULT '',
    cert_no_width     INTEGER NOT NULL DEFAULT 4,
    rev               INTEGER NOT NULL DEFAULT 0,
    qac_settings      JSONB NOT NULL DEFAULT '{}'::jsonb,
    form_templates    JSONB NOT NULL DEFAULT '{}'::jsonb,
    weld_map          JSONB NOT NULL DEFAULT '{}'::jsonb,
    register_template JSONB NOT NULL DEFAULT '{}'::jsonb,
    branding          JSONB NOT NULL DEFAULT '{}'::jsonb,
    deleted_at        TIMESTAMPTZ,
    deleted_by        BIGINT REFERENCES app_user(id),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by        BIGINT REFERENCES app_user(id),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by        BIGINT REFERENCES app_user(id),
    version           INTEGER NOT NULL DEFAULT 1
);

-- Mã dự án là định danh nghiệp vụ ("Mã dự án" trên form) và phải duy nhất
-- không phân biệt hoa/thường ⇒ citext. Partial theo deleted_at: sau khi
-- xoá mềm một dự án thì mã của nó phải dùng lại được.
CREATE UNIQUE INDEX IF NOT EXISTS idx_project_code
    ON project (code) WHERE deleted_at IS NULL;
-- "Dự án nào của tổ chức nào" — index bắt buộc cho mọi truy vấn phân quyền
-- theo org.
CREATE INDEX IF NOT EXISTS idx_project_org ON project (org_id);


-- ============================================================================
--  PHẦN 0b — BẢNG HẠ TẦNG (api-contract §7.3) — cấp tổ chức, KHÔNG có version
-- ============================================================================

-- idempotency_record: bảng làm cho header `Idempotency-Key` idempotent được.
-- Không có nó thì PWA ghi NDT hiện trường, mất mạng, gửi lại ⇒ mỗi lần gửi
-- lại tạo một dòng trùng (api-contract §1.7, D7).
--   - Cùng key + cùng request_hash + cùng user ⇒ trả lại response cũ
--     (header `Idempotent-Replay: true`).
--   - Cùng key + khác request_hash ⇒ 409 idempotency_key_reuse.
--   - Key sống 24 giờ rồi bị dọn (expires_at).
-- KHÔNG dùng `version`: đây là bảng hạ tầng, không phải bảng nghiệp vụ.
-- KHÔNG có `updated_at`/`updated_by`: một bản ghi idempotency là bất biến.
CREATE TABLE IF NOT EXISTS idempotency_record (
    key             TEXT NOT NULL,
    org_id          BIGINT NOT NULL REFERENCES org(id),
    user_id         BIGINT REFERENCES app_user(id),
    -- scope = "METHOD path" (vd "POST /api/v1/items") — dùng để gom nhóm và
    -- tra cứu; method/path tách riêng theo api-contract §1.7.
    scope           TEXT NOT NULL,
    method          TEXT,
    path            TEXT,
    request_hash    TEXT NOT NULL,
    response_status INTEGER,
    response_body   JSONB,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    expires_at      TIMESTAMPTZ NOT NULL,
    CONSTRAINT pk_idempotency_record PRIMARY KEY (org_id, key)
);

-- Dọn bản ghi hết hạn: quét theo expires_at rồi DELETE.
CREATE INDEX IF NOT EXISTS idx_idempotency_record_expires ON idempotency_record (expires_at);
-- Truy vấn "các request của user này" (api-contract §7.3: index (user_id, key)).
CREATE INDEX IF NOT EXISTS idx_idempotency_record_user ON idempotency_record (user_id, key);

-- push_subscription: endpoint Web Push (VAPID) của từng thiết bị.
-- Hệ cũ dùng timer cục bộ + Windows toast; hệ mới chuyển cảnh báo sang
-- SERVER (api-contract §4.4, D11) ⇒ server phải biết endpoint của thiết bị.
-- KHÔNG dùng `version` (bảng hạ tầng). `last_used_at` = lần gửi gần nhất;
-- `last_success_at` = lần gửi thành công thật (Web Push có thể bị chặn).
CREATE TABLE IF NOT EXISTS push_subscription (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id          BIGINT NOT NULL REFERENCES org(id),
    user_id         BIGINT REFERENCES app_user(id),
    device_id       TEXT NOT NULL,
    endpoint        TEXT NOT NULL,
    p256dh          TEXT,
    auth            TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    last_used_at    TIMESTAMPTZ,
    last_success_at TIMESTAMPTZ
);

-- Một thiết bị có thể đăng ký nhiều endpoint (vd nhiều profile trình duyệt).
CREATE UNIQUE INDEX IF NOT EXISTS idx_push_subscription_device_endpoint
    ON push_subscription (device_id, endpoint);
-- Tra cứu nhanh theo endpoint (endpoint của Web Push là chuỗi dài).
CREATE INDEX IF NOT EXISTS idx_push_subscription_endpoint ON push_subscription (endpoint);
CREATE INDEX IF NOT EXISTS idx_push_subscription_user ON push_subscription (user_id);


-- ============================================================================
--  PHẦN 1 — BẢNG CẤP CÔNG TY (từ welders.db; thêm org_id)
-- ============================================================================

-- welder: hồ sơ thợ hàn. `name` KHÔNG unique (DDL cũ chỉ có index thường
-- NOCASE) — giữ nguyên: cho phép 2 thộ trùng tên, khác họ tên.
CREATE TABLE IF NOT EXISTS welder (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id     BIGINT NOT NULL REFERENCES org(id),
    name       citext NOT NULL,
    dob        DATE,
    id_number  TEXT,
    phone      TEXT,
    photo_rel  TEXT,
    notes      TEXT,
    status     TEXT NOT NULL DEFAULT 'Active',
    deleted_at TIMESTAMPTZ,
    deleted_by BIGINT REFERENCES app_user(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1
);

-- id_number của DDL cũ KHÔNG có COLLATE NOCASE ⇒ unique phân biệt hoa/thường.
-- Giữ TEXT (không citext) để không siết chặt hơn hệ cũ — xem README §6.
CREATE UNIQUE INDEX IF NOT EXISTS idx_welder_idnumber
    ON welder (id_number) WHERE deleted_at IS NULL AND id_number IS NOT NULL AND id_number <> '';
CREATE INDEX IF NOT EXISTS idx_welder_name ON welder (name);

-- supplier: nhà cung cấp / chủ công trường. `code` là mã tự định nghĩa
-- (MasterPhase2AvailabilityShapes) — unique NOCASE khi có giá trị.
CREATE TABLE IF NOT EXISTS supplier (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id       BIGINT NOT NULL REFERENCES org(id),
    name         citext NOT NULL,
    code         citext,
    contact_name TEXT,
    phone        TEXT,
    email        TEXT,
    address      TEXT,
    notes        TEXT,
    status       TEXT NOT NULL DEFAULT 'Active' CHECK (status IN ('Active', 'Inactive')),
    deleted_at   TIMESTAMPTZ,
    deleted_by   BIGINT REFERENCES app_user(id),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by   BIGINT REFERENCES app_user(id),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by   BIGINT REFERENCES app_user(id),
    version      INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_supplier_name
    ON supplier (name) WHERE deleted_at IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_supplier_code
    ON supplier (code) WHERE deleted_at IS NULL AND code IS NOT NULL AND code <> '';

-- certificate: chứng chỉ hàn của một thợ. `code` ở đây là MÃ QUY TRÌNH
-- (vd "ASME IX") — không có index NOCASE trong DDL cũ ⇒ giữ TEXT.
-- `origin` / `qualified_position` / `note` là cột bổ sung từ S78 §8.7
-- (vòng import–export register KMDD).
CREATE TABLE IF NOT EXISTS certificate (
    id                 BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id             BIGINT NOT NULL REFERENCES org(id),
    welder_id          BIGINT NOT NULL REFERENCES welder(id),
    discipline         TEXT NOT NULL,
    process            TEXT NOT NULL,
    position           TEXT NOT NULL,
    code               TEXT NOT NULL,
    base_metal         TEXT,
    od_range           TEXT,
    thickness_range    TEXT,
    backing            TEXT,
    consumable_range   TEXT,
    date_of_test       DATE NOT NULL,
    valid_until        DATE NOT NULL,
    expiry_date        DATE,
    issuer_cert_no     citext,
    wqt_ref            TEXT,
    issued_in_project  TEXT,
    origin             TEXT NOT NULL DEFAULT 'New Qualified',
    qualified_position TEXT,
    note               TEXT,
    superseded_by      BIGINT REFERENCES certificate(id),
    deleted_at         TIMESTAMPTZ,
    deleted_by         BIGINT REFERENCES app_user(id),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by         BIGINT REFERENCES app_user(id),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by         BIGINT REFERENCES app_user(id),
    version            INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_cert_welder ON certificate (welder_id);
CREATE INDEX IF NOT EXISTS idx_cert_valid ON certificate (valid_until);
-- Số chứng chỉ là định danh nghiệp vụ: một số = một chứng chỉ.
CREATE UNIQUE INDEX IF NOT EXISTS idx_cert_issuer
    ON certificate (issuer_cert_no)
    WHERE deleted_at IS NULL AND issuer_cert_no IS NOT NULL AND issuer_cert_no <> '';
-- Index tra cứu "theo số" không phân biệt hoa/thường (NOCASE ở DDL cũ).
CREATE INDEX IF NOT EXISTS idx_cert_issuer_no ON certificate (issuer_cert_no);

-- attachment: file đính kèm (scan chứng chỉ, ảnh thợ). `rel_path` là đường dẫn
-- TƯƠNG ĐỐI trong cây thư mục dự án (luật S114: folder trên đĩa là nguồn sự
-- thật của hệ cũ); `blob_sha256` là định danh blob content-addressed của hệ
-- mới (api-contract §4.3, D10). Hai cột cùng tồn tại: file cũ vẫn nằm trên
-- đĩa, file mới nằm trong blob store.
CREATE TABLE IF NOT EXISTS attachment (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id         BIGINT NOT NULL REFERENCES org(id),
    certificate_id BIGINT REFERENCES certificate(id),
    welder_id      BIGINT REFERENCES welder(id),
    kind           TEXT,
    rel_path       TEXT NOT NULL,
    blob_sha256    TEXT,
    deleted_at     TIMESTAMPTZ,
    deleted_by     BIGINT REFERENCES app_user(id),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by     BIGINT REFERENCES app_user(id),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by     BIGINT REFERENCES app_user(id),
    version        INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_attachment_kind_cert ON attachment (kind, certificate_id);

-- welder_employment: quan hệ thợ ↔ công ty trong một khoảng thời gian.
-- ON DELETE CASCADE / SET NULL giữ nguyên như DDL cũ.
CREATE TABLE IF NOT EXISTS welder_employment (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id          BIGINT NOT NULL REFERENCES org(id),
    welder_id       BIGINT NOT NULL REFERENCES welder(id) ON DELETE CASCADE,
    supplier_id     BIGINT REFERENCES supplier(id) ON DELETE SET NULL,
    start_date      DATE NOT NULL,
    end_date        DATE,
    status          TEXT NOT NULL DEFAULT 'Active' CHECK (status IN ('Active', 'Ended')),
    employment_type TEXT NOT NULL DEFAULT 'Unspecified'
                    CHECK (employment_type IN ('Employee', 'Subcontractor', 'Unspecified')),
    role            TEXT,
    role_title      TEXT,
    grade           TEXT,
    notes           TEXT,
    deleted_at      TIMESTAMPTZ,
    deleted_by      BIGINT REFERENCES app_user(id),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id),
    version         INTEGER NOT NULL DEFAULT 1,
    CONSTRAINT ck_employment_dates CHECK (end_date IS NULL OR end_date >= start_date)
);

CREATE INDEX IF NOT EXISTS idx_employment_welder_dates
    ON welder_employment (welder_id, start_date, end_date);
CREATE INDEX IF NOT EXISTS idx_employment_supplier ON welder_employment (supplier_id);
-- DDL cũ KHÔNG có UNIQUE cho bảng này (chỉ 2 index thường) ⇒ không thêm.

-- availability_block: thợ vắng mặt / cảnh báo. `status` là cột của biến thể
-- D04 (MasterPhase2AvailabilityShapes) — nullable + CHECK như ALTER TABLE cũ.
CREATE TABLE IF NOT EXISTS availability_block (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id     BIGINT NOT NULL REFERENCES org(id),
    welder_id  BIGINT NOT NULL REFERENCES welder(id) ON DELETE CASCADE,
    start_date DATE NOT NULL,
    end_date   DATE,
    kind       TEXT NOT NULL DEFAULT 'Unavailable' CHECK (kind IN ('Unavailable', 'Warning')),
    status     TEXT CHECK (status IN ('On Leave', 'Unavailable')),
    reason     TEXT NOT NULL DEFAULT '',
    notes      TEXT,
    deleted_at TIMESTAMPTZ,
    deleted_by BIGINT REFERENCES app_user(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1,
    CONSTRAINT ck_availability_dates CHECK (end_date IS NULL OR end_date >= start_date)
);

CREATE INDEX IF NOT EXISTS idx_availability_welder_dates
    ON availability_block (welder_id, start_date, end_date);
CREATE UNIQUE INDEX IF NOT EXISTS idx_availability_block_unique
    ON availability_block (welder_id, start_date, end_date, kind) WHERE deleted_at IS NULL;

-- training_record: đào tạo / tái chứng chỉ.
CREATE TABLE IF NOT EXISTS training_record (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id          BIGINT NOT NULL REFERENCES org(id),
    welder_id       BIGINT NOT NULL REFERENCES welder(id),
    training_type   TEXT NOT NULL,
    provider        TEXT,
    completed_date  DATE NOT NULL,
    valid_until     DATE,
    certificate_ref TEXT,
    notes           TEXT,
    deleted_at      TIMESTAMPTZ,
    deleted_by      BIGINT REFERENCES app_user(id),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id),
    version         INTEGER NOT NULL DEFAULT 1,
    CONSTRAINT ck_training_dates CHECK (valid_until IS NULL OR valid_until >= completed_date)
);

CREATE INDEX IF NOT EXISTS idx_training_welder_valid ON training_record (welder_id, valid_until);
CREATE UNIQUE INDEX IF NOT EXISTS idx_training_record_unique
    ON training_record (welder_id, training_type, completed_date) WHERE deleted_at IS NULL;

-- task: việc cá nhân của người dùng (to-do cấp công ty). `folder_rel` trỏ tới
-- MỘT thư mục thật trên đĩa; thư mục là nguồn sự thật, DB chỉ giữ metadata.
CREATE TABLE IF NOT EXISTS task (
    id               BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id           BIGINT NOT NULL REFERENCES org(id),
    title            TEXT NOT NULL,
    notes            TEXT,
    due_date         DATE,
    status           TEXT NOT NULL DEFAULT 'Open' CHECK (status IN ('Open', 'Done')),
    done_at          TIMESTAMPTZ,
    entity_ref       TEXT,
    priority         TEXT NOT NULL DEFAULT 'Normal' CHECK (priority IN ('High', 'Normal', 'Low')),
    folder_rel       TEXT,
    folder_created_at TIMESTAMPTZ,
    deleted_at       TIMESTAMPTZ,
    deleted_by       BIGINT REFERENCES app_user(id),
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by       BIGINT REFERENCES app_user(id),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by       BIGINT REFERENCES app_user(id),
    version          INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_task_status ON task (status, due_date);

-- notification_history: nhật ký đã gửi thông báo. Trong hệ mới server gửi ⇒
-- thêm `sent_by` (ai đã gửi). Giữ nguyên welder_id / cert_id / task_id vì
-- chúng vẫn hợp lệ (WEEKLY_SUMMARY không tham chiếu thợ nào).
-- MÔ HÌNH A (log append-only): không có version, không xoá mềm.
CREATE TABLE IF NOT EXISTS notification_history (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id            BIGINT NOT NULL REFERENCES org(id),
    welder_id         BIGINT REFERENCES welder(id),
    cert_id           BIGINT REFERENCES certificate(id),
    task_id           BIGINT REFERENCES task(id),
    due_date          DATE,
    notification_type TEXT NOT NULL CHECK (notification_type IN
                      ('EXPIRY_ALERT', 'WEEKLY_SUMMARY', 'ELIGIBILITY_ALERT', 'TASK_DUE_ALERT')),
    title             TEXT NOT NULL,
    message           TEXT NOT NULL,
    sent_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    dismissed_at      TIMESTAMPTZ,
    rescheduled_at    TIMESTAMPTZ,
    sent_by           BIGINT REFERENCES app_user(id),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by        BIGINT REFERENCES app_user(id),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by        BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_notification_history_welder ON notification_history (welder_id);
CREATE INDEX IF NOT EXISTS idx_notification_history_cert ON notification_history (cert_id);
CREATE INDEX IF NOT EXISTS idx_notification_history_sent ON notification_history (sent_at);
CREATE INDEX IF NOT EXISTS idx_notification_history_task ON notification_history (task_id);
CREATE INDEX IF NOT EXISTS idx_notification_history_task_due ON notification_history (task_id, due_date);

-- audit_log (GỘP master + project của hệ cũ thành MỘT bảng cấp tổ chức):
--   project_id NULL  ⇒ sự kiện cấp công ty
--   project_id NOT NULL ⇒ sự kiện trong một dự án
-- `actor_id` là cột BẮT BUỘC mới: hệ cũ chỉ ghi "cái gì", không ghi "ai".
-- `entity_id` giữ TEXT vì nó trỏ nhiều loại thực thể khác nhau.
-- MÔ HÌNH A (log append-only): không có version, không xoá mềm.
CREATE TABLE IF NOT EXISTS audit_log (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    org_id       BIGINT NOT NULL REFERENCES org(id),
    project_id   BIGINT REFERENCES project(id),
    operation_id TEXT,
    entity       TEXT NOT NULL,
    entity_id    TEXT,
    action       TEXT NOT NULL,
    before_json  JSONB,
    after_json   JSONB,
    diff_json    JSONB NOT NULL,
    actor_id     BIGINT REFERENCES app_user(id),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by   BIGINT REFERENCES app_user(id),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by   BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_audit_log_created ON audit_log (created_at, id);
CREATE INDEX IF NOT EXISTS idx_audit_log_entity ON audit_log (entity, entity_id, id);
CREATE INDEX IF NOT EXISTS idx_audit_log_operation
    ON audit_log (operation_id) WHERE operation_id IS NOT NULL AND operation_id <> '';


-- ============================================================================
--  PHẦN 2 — BẢNG CẤP DỰ ÁN (từ project.db; thêm project_id)
-- ============================================================================

-- assignment: thợ được điều cho dự án. `welder_id` nay có FK thật (xem quy tắc 6)
-- và UNIQUE mở rộng thành (project_id, welder_id) — nếu giữ UNIQUE(welder_id)
-- thì một thợ chỉ được điều cho MỘT dự án trong cả hệ thống, đúng cái sai
-- mà việc gộp 2 tầng SQLite gây ra.
CREATE TABLE IF NOT EXISTS assignment (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id        BIGINT NOT NULL REFERENCES project(id),
    welder_id         BIGINT NOT NULL REFERENCES welder(id),
    welder_id_project TEXT NOT NULL,
    welder_no         INTEGER NOT NULL,
    mobilized_date    DATE,
    demob_date        DATE,
    status            TEXT NOT NULL DEFAULT 'On-roll',
    deleted_at        TIMESTAMPTZ,
    deleted_by        BIGINT REFERENCES app_user(id),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by        BIGINT REFERENCES app_user(id),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by        BIGINT REFERENCES app_user(id),
    version           INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_assignment_welder
    ON assignment (project_id, welder_id) WHERE deleted_at IS NULL;

-- register_entry: một dòng register (thợ × chứng chỉ). `cert_id` nay có FK
-- thật tới certificate — hệ cũ cố ý bỏ FK vì certificate nằm ở welders.db.
CREATE TABLE IF NOT EXISTS register_entry (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      BIGINT NOT NULL REFERENCES project(id),
    assignment_id   BIGINT NOT NULL REFERENCES assignment(id),
    cert_id         BIGINT NOT NULL REFERENCES certificate(id),
    entry_no        INTEGER NOT NULL,
    origin          TEXT NOT NULL DEFAULT 'New Qualified',
    registered_date DATE,
    status_override TEXT,
    revision        TEXT,
    deleted_at      TIMESTAMPTZ,
    deleted_by      BIGINT REFERENCES app_user(id),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id),
    version         INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_entry_assignment ON register_entry (assignment_id);
CREATE INDEX IF NOT EXISTS idx_entry_cert ON register_entry (cert_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_register_entry_unique
    ON register_entry (assignment_id, cert_id) WHERE deleted_at IS NULL;

-- quality_event: sự kiện chất lượng trên một mối hàn (NDT/Repair/Reject...).
-- UNIQUE mở rộng thêm project_id vì hệ cũ quy định trong phạm vi project.db.
-- MÔ HÌNH A (sự kiện đã xảy ra): không có version, không xoá mềm.
CREATE TABLE IF NOT EXISTS quality_event (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    assignment_id BIGINT REFERENCES assignment(id),
    welder_id     BIGINT NOT NULL REFERENCES welder(id),
    joint_ref     TEXT NOT NULL,
    event_type    TEXT NOT NULL CHECK (event_type IN ('NDT', 'Repair', 'Reject', 'Observation', 'Other')),
    method        TEXT,
    result        TEXT,
    event_date    DATE NOT NULL,
    notes         TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by    BIGINT REFERENCES app_user(id),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by    BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_quality_event_welder_joint ON quality_event (welder_id, joint_ref);
CREATE INDEX IF NOT EXISTS idx_quality_event_assignment_date ON quality_event (assignment_id, event_date);
CREATE UNIQUE INDEX IF NOT EXISTS idx_quality_event_unique
    ON quality_event (project_id, welder_id, joint_ref, event_type, event_date);

-- export_log: nhật ký xuất Excel register. Thêm project_id (hệ cũ mỗi dự án
-- một file nên không cần). MÔ HÌNH A (sự kiện đã xảy ra).
CREATE TABLE IF NOT EXISTS export_log (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    rev         TEXT NOT NULL,
    discipline  TEXT NOT NULL,
    filename    TEXT NOT NULL,
    exported_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    row_count   INTEGER NOT NULL,
    template    TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id)
);

-- wps_document: đầu vàều của một WPS (mã WPS). `wps_no` unique NOCASE.
CREATE TABLE IF NOT EXISTS wps_document (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES project(id),
    wps_no     citext NOT NULL,
    deleted_at TIMESTAMPTZ,
    deleted_by BIGINT REFERENCES app_user(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_document_no
    ON wps_document (wps_no) WHERE deleted_at IS NULL;

-- wps_revision: MỘT REVISION của WPS là một tài liệu khác nhau (ngày khác nhau),
-- nên revision là DÒNG chứ không phải cột — item hàn theo rev B phải vẫn hàn
-- theo rev B sau khi rev C ban hành. Mô hình B: status đổi Draft→Approved.
CREATE TABLE IF NOT EXISTS wps_revision (
    id                    BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id            BIGINT NOT NULL REFERENCES project(id),
    wps_document_id       BIGINT NOT NULL REFERENCES wps_document(id),
    revision              citext NOT NULL,
    title                 TEXT NOT NULL,
    discipline            citext,
    standard_code         TEXT,
    process               citext,
    position              TEXT,
    joint_type            TEXT,
    base_material         TEXT,
    p_no                  TEXT,
    group_no              TEXT,
    thickness_range       TEXT,
    od_range              TEXT,
    backing               TEXT,
    consumable_range      TEXT,
    preheat               TEXT,
    interpass_temperature TEXT,
    pwht                  TEXT,
    shielding_gas         TEXT,
    issued_date           DATE,
    approval_date         DATE,
    effective_date        DATE,
    issuer                TEXT,
    approver              TEXT,
    notes                 TEXT,
    status                TEXT NOT NULL DEFAULT 'Draft'
                          CHECK (status IN ('Draft', 'Approved', 'Obsolete')),
    deleted_at            TIMESTAMPTZ,
    deleted_by            BIGINT REFERENCES app_user(id),
    created_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by            BIGINT REFERENCES app_user(id),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by            BIGINT REFERENCES app_user(id),
    version               INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_revision_key
    ON wps_revision (wps_document_id, revision) WHERE deleted_at IS NULL;
-- Partial unique index: mỗi WPS chỉ có ĐÚNG MỘT revision ở trạng thái Approved.
-- Giữ nguyên điều kiện WHERE của DDL cũ — Postgres hỗ trợ partial index đúng
-- như SQLite, không cần viết thành trigger. Thêm `deleted_at IS NULL` vì mô
-- hình B có xoá mềm: revision Approved đã xoá mềm thì không còn "giữ chỗ".
CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_revision_approved
    ON wps_revision (wps_document_id) WHERE status = 'Approved' AND deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_wps_revision_status ON wps_revision (status);
CREATE INDEX IF NOT EXISTS idx_wps_revision_discipline ON wps_revision (discipline);
CREATE INDEX IF NOT EXISTS idx_wps_revision_process ON wps_revision (process);

-- wps_file: file đính kèm revision (PDF chính + file hỗ trợ). MÔ HÌNH A:
-- metadata của một file bất biến sau khi upload (sha256 không đổi) ⇒ không
-- có version, không xoá mềm. `sha256` đã sẵn là định danh content-addressed.
CREATE TABLE IF NOT EXISTS wps_file (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      BIGINT NOT NULL REFERENCES project(id),
    wps_revision_id BIGINT NOT NULL REFERENCES wps_revision(id),
    kind            TEXT NOT NULL CHECK (kind IN ('PrimaryPdf', 'Supporting')),
    original_name   TEXT NOT NULL,
    rel_path        TEXT NOT NULL,
    extension       TEXT NOT NULL,
    mime_type       TEXT,
    size_bytes      INTEGER NOT NULL,
    sha256          TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id)
);

-- Partial unique index: mỗi revision có nhiều file Supporting nhưng CHỈ MỘT
-- PrimaryPdf.
CREATE UNIQUE INDEX IF NOT EXISTS idx_wps_file_primary
    ON wps_file (wps_revision_id) WHERE kind = 'PrimaryPdf';
CREATE INDEX IF NOT EXISTS idx_wps_file_revision ON wps_file (wps_revision_id, kind, id);

-- item: ĐƠN VỊ GIA CÔNG — trục của toàn hệ thống mới (mối hàn, spool, xà...).
CREATE TABLE IF NOT EXISTS item (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    code        citext NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('Joint', 'PipeSpool', 'Beam', 'Assembly', 'Nozzle', 'Part', 'Csg')),
    system_ref  citext,
    area        TEXT,
    drawing_no  TEXT,
    drawing_rev TEXT,
    description TEXT,
    spec        TEXT,
    qty_planned NUMERIC NOT NULL DEFAULT 1,
    status      TEXT NOT NULL DEFAULT 'Planned'
                CHECK (status IN ('Planned', 'InProgress', 'Complete', 'Hold', 'Rejected')),
    folder_rel  TEXT,
    deleted_at  TIMESTAMPTZ,
    deleted_by  BIGINT REFERENCES app_user(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id),
    version     INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_item_code
    ON item (project_id, code) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_item_system_status ON item (project_id, system_ref, status);
CREATE INDEX IF NOT EXISTS idx_item_status ON item (project_id, status);

-- item_activity: bảng nối của toàn nền tảng — NDT, ITP, cấp vật tư, HSE, thanh
-- toán đều là DÒNG ở đây, phân biệt bằng `kind`. Không có bảng ncr riêng:
-- một NCR là activity có status='Failed'.
-- MÔ HÌNH A (sự kiện): không có version, không xoá mềm.
-- `actor_welder_id` = THỢ HÀN thực hiện công việc (không phải tài khoản
-- đăng nhập): hệ cũ ghi cột này bằng `SELECT welder_id FROM assignment WHERE
-- id = @asg` (ItemService.RecordWeld). Tên cũ `actor_id` quá mơ hồ ⇒ đổi
-- thành `actor_welder_id` cho rõ, và nay có FK thật vì welder cùng DB.
CREATE TABLE IF NOT EXISTS item_activity (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id   BIGINT NOT NULL REFERENCES project(id),
    item_id      BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL CHECK (kind IN ('Weld', 'NDT', 'ITP', 'Material', 'HSE', 'Document', 'Inspection', 'Payment')),
    ref          TEXT,
    status       TEXT NOT NULL DEFAULT 'Planned'
                 CHECK (status IN ('Planned', 'InProgress', 'Passed', 'Failed', 'Hold', 'Waived', 'N/A')),
    planned_date DATE,
    actual_date  DATE,
    actor_welder_id BIGINT REFERENCES welder(id),
    notes        TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by   BIGINT REFERENCES app_user(id),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by   BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_activity_item_kind ON item_activity (item_id, kind, status);
CREATE INDEX IF NOT EXISTS idx_activity_kind_status
    ON item_activity (project_id, kind, status, planned_date);

-- weld_event: MỘT LẦN HÀN. Ở đây thợ hàn + chứng chỉ trở thành THUỘC TÍNH
-- của lần hàn ⇒ chứng chỉ được đánh giá theo ngày welded_date, không theo
-- "hôm nay". `cert_id` nay có FK thật tới certificate. MÔ HÌNH A.
CREATE TABLE IF NOT EXISTS weld_event (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      BIGINT NOT NULL REFERENCES project(id),
    item_id         BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    assignment_id   BIGINT REFERENCES assignment(id),
    cert_id         BIGINT REFERENCES certificate(id),
    wps_revision_id BIGINT REFERENCES wps_revision(id),
    process         TEXT,
    position        TEXT,
    joint_type      TEXT,
    qty             NUMERIC NOT NULL DEFAULT 1,
    consumable      TEXT,
    preheat_c       NUMERIC,
    pwht            TEXT,
    welded_date     DATE,
    result          TEXT CHECK (result IN ('Acceptable', 'Rejected', 'Repaired')),
    notes           TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_weld_event_item ON weld_event (item_id, welded_date);
CREATE INDEX IF NOT EXISTS idx_weld_event_cert ON weld_event (cert_id);
CREATE INDEX IF NOT EXISTS idx_weld_event_assignment ON weld_event (assignment_id);

-- drawing: BẢN VẼ là một dòng, không phải hai cột text trên item.
-- `file_blob_sha256` là định danh blob content-addressed (api-contract §4.3),
-- `file_rel` là đường dẫn trong cây thư mục dự án của hệ cũ.
CREATE TABLE IF NOT EXISTS drawing (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id      BIGINT NOT NULL REFERENCES project(id),
    number          citext NOT NULL,
    revision        citext NOT NULL DEFAULT '',
    title           TEXT,
    discipline      TEXT,
    supersedes_id   BIGINT REFERENCES drawing(id),
    file_rel        TEXT,
    file_blob_sha256 TEXT,
    file_bytes      INTEGER,
    issue_date      DATE,
    received_date   DATE,
    status          TEXT NOT NULL DEFAULT 'Current'
                    CHECK (status IN ('Current', 'Superseded', 'Void', 'ForConstruction', 'ForReview')),
    notes           TEXT,
    deleted_at      TIMESTAMPTZ,
    deleted_by      BIGINT REFERENCES app_user(id),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by      BIGINT REFERENCES app_user(id),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by      BIGINT REFERENCES app_user(id),
    version         INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_drawing_number_rev
    ON drawing (project_id, number, revision) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_drawing_number ON drawing (project_id, number);
CREATE INDEX IF NOT EXISTS idx_drawing_status ON drawing (project_id, status, number);

-- item_drawing: item nào được gia công theo bản vẽ nào. `role` phân biệt
-- bản vẽ gia công / lắp ráp / chi tiết / tham khảo.
CREATE TABLE IF NOT EXISTS item_drawing (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES project(id),
    item_id    BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    drawing_id BIGINT NOT NULL REFERENCES drawing(id) ON DELETE CASCADE,
    role       TEXT NOT NULL DEFAULT 'Fabrication'
               CHECK (role IN ('Fabrication', 'Assembly', 'Detail', 'Reference')),
    deleted_at TIMESTAMPTZ,
    deleted_by BIGINT REFERENCES app_user(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_item_drawing_item ON item_drawing (item_id, role);
CREATE INDEX IF NOT EXISTS idx_item_drawing_drawing ON item_drawing (drawing_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_item_drawing_unique
    ON item_drawing (item_id, drawing_id, role) WHERE deleted_at IS NULL;

-- ndt_result: chi tiết phía sau một item_activity kind='NDT'. MÔ HÌNH A.
CREATE TABLE IF NOT EXISTS ndt_result (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id        BIGINT NOT NULL REFERENCES project(id),
    activity_id       BIGINT NOT NULL REFERENCES item_activity(id) ON DELETE CASCADE,
    item_id           BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    method            TEXT NOT NULL
                      CHECK (method IN ('RT', 'UT', 'MT', 'PT', 'VT', 'PMI', 'HT', 'Other')),
    technique         TEXT,
    procedure_ref     TEXT,
    acceptance_code   TEXT,
    acceptance_clause TEXT,
    report_no         TEXT,
    examined_on       DATE,
    coverage_pct      NUMERIC,
    result            TEXT NOT NULL DEFAULT 'Pending'
                      CHECK (result IN ('Pending', 'Accept', 'Reject', 'Repair', 'Rework')),
    defect_type       TEXT,
    defect_size       TEXT,
    defect_location   TEXT,
    repair_ref        TEXT,
    inspector         TEXT,
    report_file_rel   TEXT,
    thickness_mm      NUMERIC,
    weld_length_mm    NUMERIC,
    defect_length_mm  NUMERIC,
    cyclic_loading    BOOLEAN NOT NULL DEFAULT FALSE,
    notes             TEXT,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by        BIGINT REFERENCES app_user(id),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by        BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_ndt_activity ON ndt_result (activity_id);
CREATE INDEX IF NOT EXISTS idx_ndt_item_method ON ndt_result (item_id, method);
CREATE INDEX IF NOT EXISTS idx_ndt_result ON ndt_result (project_id, result, examined_on);
-- Partial unique index: một số báo cáo = một lần kiểm tra; trùng số là lỗi
-- gõ, không phải lần kiểm tra thứ hai.
CREATE UNIQUE INDEX IF NOT EXISTS idx_ndt_report_no
    ON ndt_result (project_id, report_no) WHERE report_no IS NOT NULL AND report_no <> '';

-- material_issue: vật tư (heat/lot) đã cấp cho item nào. `supplier_id` nay có
-- FK thật tới supplier (hệ cũ không có vì supplier nằm ở welders.db).
-- MÔ HÌNH A: bảng tương thích, chỉ ETL ghi (api-contract Q6) — API phục vụ
-- material_item + material_allocation.
CREATE TABLE IF NOT EXISTS material_issue (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    item_id       BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    supplier_id   BIGINT REFERENCES supplier(id),
    heat_number   citext,
    material_spec citext,
    grade         citext,
    size          TEXT,
    qty           NUMERIC NOT NULL DEFAULT 1,
    unit          TEXT NOT NULL DEFAULT 'pc',
    mtr_ref       TEXT,
    mtr_file_rel  TEXT,
    issued_on     DATE,
    issued_by     TEXT,
    notes         TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by    BIGINT REFERENCES app_user(id),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by    BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_material_item ON material_issue (item_id);
-- Truy vấn ngược quan trọng nhất: "tất cả món đã dùng heat này".
CREATE INDEX IF NOT EXISTS idx_material_heat
    ON material_issue (project_id, heat_number) WHERE heat_number IS NOT NULL AND heat_number <> '';
CREATE INDEX IF NOT EXISTS idx_material_spec ON material_issue (project_id, material_spec, grade);

-- punch_item: một KHIẾM CHẨT (punch list) — có người phụ trách, có hạn, có trạng
-- thái, nên không thể gộp vào ndt_result. Mô hình B (Open→Closed là vòng đời).
CREATE TABLE IF NOT EXISTS punch_item (
    id            BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id    BIGINT NOT NULL REFERENCES project(id),
    item_id       BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    ndt_result_id BIGINT REFERENCES ndt_result(id) ON DELETE SET NULL,
    ref           TEXT,
    title         TEXT NOT NULL,
    status        TEXT NOT NULL DEFAULT 'Open' CHECK (status IN ('Open', 'InProgress', 'Closed', 'Void')),
    raised_on     DATE,
    raised_by     TEXT,
    due_on        DATE,
    closed_on     DATE,
    closed_by     TEXT,
    notes         TEXT,
    deleted_at    TIMESTAMPTZ,
    deleted_by    BIGINT REFERENCES app_user(id),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by    BIGINT REFERENCES app_user(id),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by    BIGINT REFERENCES app_user(id),
    version       INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_punch_status_due ON punch_item (project_id, status, due_on);
CREATE INDEX IF NOT EXISTS idx_punch_item ON punch_item (item_id);
-- Partial unique index: một lần kiểm tra sinh ra nhiều nhất MỘT punch item.
CREATE UNIQUE INDEX IF NOT EXISTS idx_punch_ndt
    ON punch_item (ndt_result_id) WHERE deleted_at IS NULL AND ndt_result_id IS NOT NULL;

-- qac_import_batch: nhật ký import BOM / Weld Map (append-only, không sửa).
-- MÔ HÌNH A.
CREATE TABLE IF NOT EXISTS qac_import_batch (
    id                  BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id          BIGINT NOT NULL REFERENCES project(id),
    dataset_kind        TEXT NOT NULL CHECK (dataset_kind IN ('BOM', 'WeldMap')),
    source_name         TEXT NOT NULL,
    source_sha256       TEXT NOT NULL,
    source_sheet        TEXT NOT NULL,
    project_code        TEXT NOT NULL,
    row_count           INTEGER NOT NULL,
    mapping_revision    TEXT NOT NULL,
    match_basis_batch_id BIGINT,
    match_basis_sha256  TEXT,
    imported_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    operation_id        TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by          BIGINT REFERENCES app_user(id),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by          BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_qac_import_batch_dataset
    ON qac_import_batch (project_id, dataset_kind, imported_at DESC, id DESC);

-- qac_source_row: snapshot append-only "file nói gì" (không đổi kể cả file gốc
-- thay đổi). Cột đo giữ TEXT vì lấy nguyên văn từ workbook khách. MÔ HÌNH A.
CREATE TABLE IF NOT EXISTS qac_source_row (
    id                     BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id             BIGINT NOT NULL REFERENCES project(id),
    batch_id               BIGINT NOT NULL REFERENCES qac_import_batch(id) ON DELETE CASCADE,
    source_row             INTEGER NOT NULL,
    piece_mark_no          citext NOT NULL,
    piece_mark_no02        TEXT,
    assembly_code          TEXT,
    description            TEXT,
    piece_description      TEXT,
    piece_description_no02 TEXT,
    thickness_mm           TEXT,
    unit                   TEXT,
    weld_map_drawing_no    citext,
    joint_no               citext,
    thickness_weld         TEXT,
    weld_type              TEXT,
    length_weld            TEXT,
    wps_no                 TEXT,
    ut_percent             TEXT,
    mt_percent             TEXT,
    fields_json            JSONB NOT NULL,
    created_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by             BIGINT REFERENCES app_user(id),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by             BIGINT REFERENCES app_user(id),
    CONSTRAINT uq_qac_source_row UNIQUE (batch_id, source_row)
);

CREATE INDEX IF NOT EXISTS idx_qac_source_row_batch ON qac_source_row (batch_id, source_row);
CREATE INDEX IF NOT EXISTS idx_qac_source_row_mark ON qac_source_row (project_id, piece_mark_no);
CREATE INDEX IF NOT EXISTS idx_qac_source_row_joint
    ON qac_source_row (project_id, weld_map_drawing_no, joint_no);

-- weld_map_row: bản THIẾT KẾ các mối hàn. MÔ HÌNH A — mỗi lần import là MỘT
-- DÒNG MỚI theo lô, dòng cũ không bị sửa. Vì vậy unique KHÔNG còn là
-- (weld_map_drawing_no, joint_no) — nếu giữ, lô import mới nạp lại đúng mối
-- hàn đó sẽ vi phạm ràng buộc. Unique nay là (weld_map_drawing_no, joint_no,
-- batch_id): cùng mối hàn trong CÙNG lô là duy nhất, cùng mối hàn ở lô khác
-- là một dòng mới hợp lệ. (Xem README §5 — quyết định đã chọn.)
-- 34 cột dữ liệu sinh từ danh sách Bindings của ProjectWeldMapDdl.
CREATE TABLE IF NOT EXISTS weld_map_row (
    id                       BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id               BIGINT NOT NULL REFERENCES project(id),
    project_code             TEXT,
    facility_code            TEXT,
    priority                 TEXT,
    afc_drawing_no           TEXT,
    afc_sheet                TEXT,
    afc_rev                  TEXT,
    weld_map_drawing_no      citext,
    wm_sheet                 TEXT,
    wm_rev                   TEXT,
    piece_mark_no            citext,
    piece_description        TEXT,
    piece_mat                TEXT,
    part_cat                 TEXT,
    piece_mark_no02          TEXT,
    piece_description_no02   TEXT,
    piece2_mat               TEXT,
    piece2_cat               TEXT,
    inspection_level         TEXT,
    structural_category      TEXT,
    joint_no                 citext,
    weld_type                TEXT,
    cat                      TEXT,
    catcal                   TEXT,
    utlam_percent            TEXT,
    ut_percent               TEXT,
    mt_percent               TEXT,
    rt_percent               TEXT,
    pt_percent               TEXT,
    paut_percent             TEXT,
    length_weld              TEXT,
    thickness_weld           TEXT,
    wps_no                   TEXT,
    remark                   TEXT,
    fabrication_type         TEXT,
    extra_json               JSONB,
    rev                      TEXT,
    -- batch_id NOT NULL: nếu nullable thì những dòng có batch_id NULL không
    -- bị unique (weld_map_drawing_no, joint_no, batch_id) ràng buộc ⇒ ràng
    -- buộc đó trở nên vô dụng với chính các dòng đó. Mọi dòng Weld Map phải
    -- thuộc một lô import.
    batch_id                 BIGINT NOT NULL REFERENCES qac_import_batch(id),
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by               BIGINT REFERENCES app_user(id),
    updated_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by               BIGINT REFERENCES app_user(id)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_weld_map_identity
    ON weld_map_row (weld_map_drawing_no, joint_no, batch_id);
CREATE INDEX IF NOT EXISTS idx_weld_map_batch ON weld_map_row (batch_id);
CREATE INDEX IF NOT EXISTS idx_weld_map_piece ON weld_map_row (project_id, piece_mark_no);


-- ============================================================================
--  PHẦN 3 — 9 BẢNG MỚI (plan-platform-v2 §2.4)
-- ============================================================================

-- material_item: vật tư có vòng đời riêng (heat no, MTC) — khác material_issue
-- (sổ cấp). `mtc_blob_sha256` là định danh blob content-addressed
-- (api-contract §4.3). Tên index đổi từ `idx_material_heat` (tên trong §2.4)
-- sang `idx_material_item_heat` vì material_issue ĐÃ chiếm tên `idx_material_heat`
-- — trong hệ cũ hai bảng này nằm ở hai file khác nhau nên trùng tên được,
-- nay cùng một schema thì tên index phải là duy nhất toàn schema.
CREATE TABLE IF NOT EXISTS material_item (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id     BIGINT NOT NULL REFERENCES project(id),
    heat_no        citext NOT NULL,
    mtc_no         TEXT,
    description    TEXT,
    grade          TEXT,
    spec           TEXT,
    size           TEXT,
    qty            NUMERIC,
    unit           TEXT,
    supplier_id    BIGINT REFERENCES supplier(id),
    received_date  DATE,
    location       TEXT,
    mtc_rel        TEXT,
    mtc_blob_sha256 TEXT,
    deleted_at     TIMESTAMPTZ,
    deleted_by     BIGINT REFERENCES app_user(id),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by     BIGINT REFERENCES app_user(id),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by     BIGINT REFERENCES app_user(id),
    version        INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_material_item_heat
    ON material_item (project_id, heat_no) WHERE deleted_at IS NULL;

-- material_allocation: vật tư nào dùng cho item nào (bảng nối).
CREATE TABLE IF NOT EXISTS material_allocation (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    material_id BIGINT NOT NULL REFERENCES material_item(id) ON DELETE CASCADE,
    item_id     BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    qty         NUMERIC,
    deleted_at  TIMESTAMPTZ,
    deleted_by  BIGINT REFERENCES app_user(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id),
    version     INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_material_allocation_unique
    ON material_allocation (material_id, item_id) WHERE deleted_at IS NULL;

-- permit: giấy phép làm việc (nóng/confined space/trên cao/đào). HSE độc lập
-- với trục gia công — permit gắn theo KHU VỰC + THỜI GIAN, không theo mối hàn.
CREATE TABLE IF NOT EXISTS permit (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES project(id),
    permit_no  citext NOT NULL,
    kind       TEXT CHECK (kind IN ('HotWork', 'ConfinedSpace', 'WorkingAtHeight', 'Excavation')),
    area       TEXT,
    valid_from DATE,
    valid_to   DATE,
    issued_by  TEXT,
    status     TEXT NOT NULL DEFAULT 'Open' CHECK (status IN ('Open', 'Closed', 'Expired')),
    notes      TEXT,
    deleted_at TIMESTAMPTZ,
    deleted_by BIGINT REFERENCES app_user(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_permit_no
    ON permit (project_id, permit_no) WHERE deleted_at IS NULL;

-- toolbox_talk: họp an toàn đầu ca.
CREATE TABLE IF NOT EXISTS toolbox_talk (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES project(id),
    topic      TEXT NOT NULL,
    area       TEXT,
    talk_date  DATE NOT NULL,
    attendees  INTEGER NOT NULL DEFAULT 0,
    notes      TEXT,
    deleted_at TIMESTAMPTZ,
    deleted_by BIGINT REFERENCES app_user(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by BIGINT REFERENCES app_user(id),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by BIGINT REFERENCES app_user(id),
    version    INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_toolbox_talk_date ON toolbox_talk (project_id, talk_date);

-- hse_event: sự cố / near-miss / quan sát. `closed` là cờ đóng (INTEGER 0/1 ở
-- hệ cũ) ⇒ BOOLEAN trong Postgres. Mô hình B (api-contract Q2): có vòng đời
-- đóng/mở ⇒ có version.
CREATE TABLE IF NOT EXISTS hse_event (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    event_date  DATE NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('Incident', 'NearMiss', 'Observation')),
    area        TEXT,
    description TEXT,
    severity    TEXT,
    action      TEXT,
    closed      BOOLEAN NOT NULL DEFAULT FALSE,
    deleted_at  TIMESTAMPTZ,
    deleted_by  BIGINT REFERENCES app_user(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id),
    version     INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_hse_event_date ON hse_event (project_id, event_date, kind);

-- itp_document: ITP (Inspection & Test Plan) của dự án. Có project_id vì
-- project_id là cột phân biệt của MỌI bảng cấp dự án (plan-rebuild §3.1).
CREATE TABLE IF NOT EXISTS itp_document (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id  BIGINT NOT NULL REFERENCES project(id),
    code        citext NOT NULL,
    title       TEXT,
    rev         TEXT,
    status      TEXT NOT NULL DEFAULT 'Draft'
                CHECK (status IN ('Draft', 'Issued', 'Approved', 'Superseded')),
    issued_date DATE,
    folder_rel  TEXT,
    deleted_at  TIMESTAMPTZ,
    deleted_by  BIGINT REFERENCES app_user(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by  BIGINT REFERENCES app_user(id),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by  BIGINT REFERENCES app_user(id),
    version     INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_itp_document_code ON itp_document (project_id, code);

-- itp_line: ĐỊNH NGHĨA một điểm kiểm tra trong ITP (chưa phải kết quả).
CREATE TABLE IF NOT EXISTS itp_line (
    id                  BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id          BIGINT NOT NULL REFERENCES project(id),
    itp_id              BIGINT NOT NULL REFERENCES itp_document(id) ON DELETE CASCADE,
    item_no             TEXT NOT NULL,
    activity_kind       TEXT,
    stage               TEXT NOT NULL
                        CHECK (stage IN ('Fabrication', 'HoldPoint', 'Witness', 'Review')),
    acceptance_criteria TEXT,
    status              TEXT NOT NULL DEFAULT 'Planned'
                        CHECK (status IN ('Planned', 'InProgress', 'Passed', 'Failed', 'Hold', 'Waived', 'N/A')),
    deleted_at          TIMESTAMPTZ,
    deleted_by          BIGINT REFERENCES app_user(id),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by          BIGINT REFERENCES app_user(id),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by          BIGINT REFERENCES app_user(id),
    version             INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_itp_line_document ON itp_line (itp_id);

-- itp_signoff: điểm kiểm tra đã đạt trên item nào (kết quả ký).
-- Mô hình B (api-contract Q1): có UNIQUE(itp_line_id, item_id) VÀ status đi
-- Pending→Passed ⇒ dòng được cập nhật ⇒ có version.
CREATE TABLE IF NOT EXISTS itp_signoff (
    id             BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id     BIGINT NOT NULL REFERENCES project(id),
    itp_line_id    BIGINT NOT NULL REFERENCES itp_line(id) ON DELETE CASCADE,
    item_id        BIGINT NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    status         TEXT NOT NULL DEFAULT 'Pending'
                   CHECK (status IN ('Pending', 'Passed', 'Failed', 'N/A', 'Waived')),
    signed_by      TEXT,
    signed_date    DATE,
    evidence_rel   TEXT,
    evidence_blob_sha256 TEXT,
    notes          TEXT,
    deleted_at     TIMESTAMPTZ,
    deleted_by     BIGINT REFERENCES app_user(id),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by     BIGINT REFERENCES app_user(id),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by     BIGINT REFERENCES app_user(id),
    version        INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_itp_signoff_unique
    ON itp_signoff (itp_line_id, item_id) WHERE deleted_at IS NULL;

-- milestone: mốc tiến độ / nghiệm thu / thanh toán. Tiến độ KHÔNG cần bảng
-- riêng (tính từ item_activity); milestone giữ phần "tiền" (trọng số, hợp
-- đồng, hoá đơn) và các mốc nghiệm thu. API chỉ GET (api-contract D13)
-- ⇒ MÔ HÌNH A: không có version, không xoá mềm.
CREATE TABLE IF NOT EXISTS milestone (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id   BIGINT NOT NULL REFERENCES project(id),
    code         TEXT,
    title        TEXT,
    target_date  DATE,
    status       TEXT NOT NULL DEFAULT 'Planned'
                 CHECK (status IN ('Planned', 'InProgress', 'Complete', 'Hold', 'Delayed', 'Cancelled')),
    weight_pct   NUMERIC,
    amount       NUMERIC,
    currency     TEXT NOT NULL DEFAULT 'VND',
    invoice_no   TEXT,
    invoice_date DATE,
    paid_amount  NUMERIC,
    notes        TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_by   BIGINT REFERENCES app_user(id),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_by   BIGINT REFERENCES app_user(id)
);

CREATE INDEX IF NOT EXISTS idx_milestone_status ON milestone (project_id, status, target_date);
