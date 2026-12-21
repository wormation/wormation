ALTER TABLE internal_table_columns
    DROP CONSTRAINT internal_table_columns_kind_check,
    ADD CONSTRAINT internal_table_columns_kind_check CHECK (kind IN (
        'int', 'bigint', 'float', 'boolean', 'varchar', 'text', 'json',
        'date', 'datetime', 'timestamp', 'time', 'money', 'link',
        'rating', 'color', 'single_select',
        'url', 'email', 'phone', 'uuid', 'external_id', 'ip_address',
        'decimal', 'percentage', 'duration'
    )),
    ADD CONSTRAINT internal_table_decimal_settings CHECK (
        kind <> 'decimal' OR (
            settings->>'type' = 'decimal'
            AND jsonb_typeof(settings->'precision') = 'number'
            AND jsonb_typeof(settings->'scale') = 'number'
            AND (settings->>'precision')::integer BETWEEN 1 AND 38
            AND (settings->>'scale')::integer BETWEEN 0 AND (settings->>'precision')::integer
        ) IS TRUE
    );
