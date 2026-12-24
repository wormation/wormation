-- The parent index covers existing partitions and is inherited by new tenants.
-- NULL folder IDs form one Unfiled location per tenant.
CREATE UNIQUE INDEX internal_tables_folder_name
    ON internal_tables (tenant_id, folder_id, lower(name)) NULLS NOT DISTINCT;
DROP INDEX internal_tables_name;
