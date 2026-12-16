-- NULL keeps item selectors separate from the existing KV uniqueness key.
ALTER TABLE secret_references
    ALTER COLUMN path DROP NOT NULL,
    ALTER COLUMN field_key DROP NOT NULL,
    ADD COLUMN connect_locator jsonb,
    ADD CONSTRAINT secret_reference_locator CHECK (
        (connect_locator IS NULL AND path IS NOT NULL AND field_key IS NOT NULL)
        OR (connect_locator IS NOT NULL AND path IS NULL AND field_key IS NULL)
    ),
    ADD UNIQUE (tenant_id, manager_id, connect_locator);
