ALTER TABLE internal_table_columns
    ADD COLUMN index_mode text NOT NULL DEFAULT 'none'
        CHECK (index_mode IN ('none', 'standard', 'unique')),
    DROP CONSTRAINT internal_table_columns_kind_check,
    ADD CONSTRAINT internal_table_columns_kind_check CHECK (kind IN (
        'int', 'bigint', 'float', 'boolean', 'varchar', 'text', 'json',
        'date', 'datetime', 'timestamp', 'time', 'money', 'link',
        'rating', 'color', 'single_select',
        'url', 'email', 'phone', 'uuid', 'external_id', 'ip_address'
    ));
