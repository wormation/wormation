ALTER TABLE internal_table_views
    ADD COLUMN sort jsonb NOT NULL DEFAULT '[]'
        CONSTRAINT internal_table_views_sort_check CHECK (jsonb_typeof(sort) = 'array');
