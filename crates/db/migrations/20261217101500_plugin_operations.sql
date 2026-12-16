-- Grants belong to this exact installation, not its package name or signer.
-- Map fully qualified kinds to explicitly permitted operation names.
ALTER TABLE plugin_versions ADD COLUMN operation_grants jsonb NOT NULL DEFAULT '{}'
    CHECK (jsonb_typeof(operation_grants) = 'object');
