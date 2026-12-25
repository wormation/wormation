-- One disposable copy of the public curated plugin catalog per deployment.
CREATE TABLE curated_plugin_cache (
    singleton boolean PRIMARY KEY CHECK (singleton),
    catalog jsonb,
    etag text,
    -- Changes only when the content does.
    generation bigint NOT NULL DEFAULT 0,
    validated_at timestamptz,
    lease uuid,
    lease_until timestamptz,
    retry_at timestamptz
);
INSERT INTO curated_plugin_cache(singleton) VALUES (true);
