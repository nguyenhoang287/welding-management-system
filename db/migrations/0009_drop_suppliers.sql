-- 0009: XOÁ SẠCH CHỨC NĂNG SUPPLIERS (08/11/2026, chủ dự án chốt "xoá triệt để").
--
-- Bảng supplier từng là danh mục dùng chung ba nơi: sổ riêng (/suppliers),
-- "công ty chủ quản" trên kỳ làm việc của thợ (welder_employment.supplier_id),
-- và ô Supplier khi nhập vật tư (material_item.supplier_id). Cả ba đường UI/API
-- đã bỏ trong cùng đợt này; migration này dọn phần dữ liệu.
--
-- material_issue.supplier_id không có API phục vụ (bảng tương thích, chỉ ETL
-- ghi — api-contract Q6) nhưng vẫn phải drop cột trước khi drop bảng, nếu không
-- FK còn níu bảng supplier.
--
-- DROP COLUMN của PostgreSQL tự gỡ cả FK constraint lẫn index đứng riêng trên
-- cột đó, nên không cần DROP CONSTRAINT trước; các DROP INDEX/DROP TABLE vẫn
-- ghi với IF EXISTS để chạy lại an toàn.

-- 1. Các cột FK trỏ ra supplier (gộp cả index idx_employment_supplier theo cột)
ALTER TABLE welder_employment DROP COLUMN IF EXISTS supplier_id;
ALTER TABLE material_item      DROP COLUMN IF EXISTS supplier_id;
ALTER TABLE material_issue     DROP COLUMN IF EXISTS supplier_id;

-- 2. Bảng danh mục + index của nó (0001: idx_supplier_name, idx_supplier_code; 0007: idx_supplier_updated)
DROP TABLE IF EXISTS supplier;
