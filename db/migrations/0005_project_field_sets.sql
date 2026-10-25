-- 0005 — Per-project field sets and per-row custom values (Wave 2M).
--
-- Each project shapes its own columns on the three standalone modules
-- (drawing list, bill of material, weld map). The plan is explicit: column
-- definitions are DATA on the project, values are DATA on the row, and no
-- table gains a column per project. A canonical column is hidden, never
-- dropped; "removing" a custom field archives the definition while the values
-- already entered stay in extra_json and in every API response that reads it.
--
--   project.field_sets      — the definitions, one block per entity:
--                             { "Drawing": { "hiddenColumns": [...],
--                                            "customFields": [...] }, ... }
--   drawing.extra_json      — custom values of one drawing row
--   material_item.extra_json — custom values of one material row
--
-- weld_map_row.extra_json already exists (0001): the weld map has carried
-- values outside its 34 canonical columns from the day the table was written.

ALTER TABLE project
    ADD COLUMN IF NOT EXISTS field_sets JSONB NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE drawing
    ADD COLUMN IF NOT EXISTS extra_json JSONB;

ALTER TABLE material_item
    ADD COLUMN IF NOT EXISTS extra_json JSONB;
