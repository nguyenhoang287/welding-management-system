-- 0043: Dong bo lien ket WPS khi ma WPS tren weld map thay doi.
-- Chi tu dong chon revision Approved, giu lien ket lich su da duyet neu ma khong doi.
CREATE OR REPLACE FUNCTION wms_refresh_joint_wps(target_joint BIGINT) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    latest_no TEXT;
    selected_revision BIGINT;
    current_joint joint%ROWTYPE;
BEGIN
    SELECT * INTO current_joint FROM joint WHERE id = target_joint FOR UPDATE;
    IF NOT FOUND THEN
        RETURN;
    END IF;

    SELECT NULLIF(btrim(m.wps_no), '') INTO latest_no
    FROM weld_map_row m
    WHERE m.project_id = current_joint.project_id
      AND m.weld_map_drawing_no = current_joint.weld_map_drawing_no
      AND m.joint_no = current_joint.joint_no
    ORDER BY m.id DESC LIMIT 1;
    IF NOT FOUND THEN
        RETURN;
    END IF;

    IF latest_no IS NOT NULL
       AND latest_no::citext = btrim(current_joint.wps_no_raw)::citext
       AND NOT current_joint.wps_needs_review
       AND EXISTS (
           SELECT 1 FROM wps_revision r
           WHERE r.id = current_joint.wps_revision_id
             AND r.project_id = current_joint.project_id
             AND r.deleted_at IS NULL AND r.status IN ('Approved', 'Obsolete')
       ) THEN
        RETURN;
    END IF;

    SELECT r.id INTO selected_revision
    FROM wps_document d
    JOIN wps_revision r ON r.wps_document_id = d.id AND r.project_id = d.project_id
    WHERE d.project_id = current_joint.project_id
      AND btrim(d.wps_no::text)::citext = latest_no::citext AND d.deleted_at IS NULL
      AND r.status = 'Approved' AND r.deleted_at IS NULL
    ORDER BY r.id DESC LIMIT 1;

    UPDATE joint
    SET wps_no_raw = latest_no,
        wps_revision_id = selected_revision,
        wps_needs_review = (latest_no IS NOT NULL AND selected_revision IS NULL)
    WHERE id = target_joint
      AND (wps_no_raw, wps_revision_id, wps_needs_review)
          IS DISTINCT FROM (latest_no, selected_revision, (latest_no IS NOT NULL AND selected_revision IS NULL));
END $$;

CREATE OR REPLACE FUNCTION wms_sync_joint_wps() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM wms_refresh_joint_wps(j.id)
    FROM joint j
    WHERE j.project_id = NEW.project_id AND j.weld_map_drawing_no = NEW.weld_map_drawing_no
      AND j.joint_no = NEW.joint_no;
    RETURN NEW;
END $$;

-- Ten trigger phai dung sau trg_wms_sync_joint_ndt_requirement (tao joint).
CREATE TRIGGER trg_wms_sync_joint_wps
    AFTER INSERT OR UPDATE OF wps_no ON weld_map_row
    FOR EACH ROW EXECUTE FUNCTION wms_sync_joint_wps();

-- Sua hinh chieu cu tu weld map hien hanh ma khong sua ban ghi WPS goc.
DO $$
BEGIN
    PERFORM wms_refresh_joint_wps(j.id)
    FROM joint j
    WHERE EXISTS (
        SELECT 1 FROM weld_map_row m
        WHERE m.project_id = j.project_id AND m.weld_map_drawing_no = j.weld_map_drawing_no
          AND m.joint_no = j.joint_no
    )
    ORDER BY j.id;
END $$;
