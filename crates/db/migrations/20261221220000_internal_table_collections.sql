ALTER TABLE internal_table_columns
    DROP CONSTRAINT internal_table_columns_kind_check,
    ADD CONSTRAINT internal_table_columns_kind_check CHECK (kind IN (
        'int', 'bigint', 'float', 'boolean', 'varchar', 'text', 'json',
        'date', 'datetime', 'timestamp', 'time', 'money', 'link',
        'rating', 'color', 'single_select',
        'url', 'email', 'phone', 'uuid', 'external_id', 'ip_address',
        'decimal', 'percentage', 'duration', 'multi_select', 'tags'
    )),
    ADD CONSTRAINT internal_table_collection_settings CHECK (
        (kind NOT IN ('multi_select','tags') OR index_mode <> 'unique')
        AND (kind <> 'tags' OR settings IS NULL)
        AND (kind <> 'multi_select' OR (
            settings->>'type' = 'multi_select'
            AND jsonb_typeof(settings->'options') = 'array'
            AND jsonb_array_length(settings->'options') BETWEEN 1 AND 100
        ) IS TRUE)
    );
