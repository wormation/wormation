ALTER TABLE tenants ADD COLUMN timezone text NOT NULL DEFAULT 'UTC';
-- Keep the author's choice in settings, even when a revision is restored or exported.
ALTER TABLE flow_versions ADD COLUMN published_timezone text;

CREATE FUNCTION wormation_flow_timezone(tenant uuid, settings jsonb)
RETURNS text LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN settings->>'timezone' = 'tenant'
        THEN (SELECT t.timezone FROM tenants t WHERE t.id = tenant)
        ELSE coalesce(settings->>'timezone', 'UTC') END
$$;

-- A run always has a concrete zone. Historical settings without a preference
-- already mean UTC and remain byte-for-byte unchanged.
CREATE FUNCTION wormation_run_settings(tenant uuid, settings jsonb, published_zone text DEFAULT NULL)
RETURNS jsonb LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN settings->>'timezone' = 'tenant'
        THEN jsonb_set(settings, '{timezone}', to_jsonb(coalesce(published_zone, wormation_flow_timezone(tenant, settings))))
        ELSE settings END
$$;
