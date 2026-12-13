-- 0044: Dung cung ket qua QC co hieu luc cho cac man hinh, bao cao va phe duyet.
-- Ket qua goc giu nguyen; chi ban sua Applied moi nhat tham gia hinh chieu.
CREATE VIEW qc_inspection_effective_result AS
SELECT r.id, r.inspection_id, r.project_id, r.weld_map_drawing_no, r.joint_no,
       COALESCE((a.after_json->>'inspectionDate')::date, r.inspection_date) AS inspection_date,
       COALESCE(a.after_json->>'reportNo', r.report_no) AS report_no,
       COALESCE(a.after_json->>'acceptanceStandard', r.acceptance_standard) AS acceptance_standard,
       COALESCE(a.after_json->>'acceptanceClause', r.acceptance_clause) AS acceptance_clause,
       COALESCE(a.after_json->>'result', r.result) AS result,
       COALESCE(a.after_json->>'inspector', r.inspector) AS inspector,
       a.after_json->>'inspector' AS amended_inspector,
       COALESCE(a.after_json->>'notes', r.notes) AS notes,
       (a.after_json->>'coveragePercent')::numeric AS amended_coverage,
       COALESCE((a.after_json->>'inspectorUserId')::bigint, r.inspector_user_id) AS inspector_user_id,
       r.reexamines_repair_id, r.created_at, r.created_by
FROM qc_inspection_result r
LEFT JOIN LATERAL (
    SELECT m.after_json FROM qc_inspection_result_amendment m
    WHERE m.result_id = r.id AND m.project_id = r.project_id AND m.status = 'Applied'
    ORDER BY m.decided_at DESC, m.id DESC
    LIMIT 1
) a ON true;
