ALTER TABLE plugin_versions
    ADD COLUMN operation_requests jsonb NOT NULL DEFAULT '{}',
    ADD CHECK (jsonb_typeof(operation_requests) = 'object'
        AND operation_requests @> operation_grants
        AND (enabled OR operation_grants = '{}'));
