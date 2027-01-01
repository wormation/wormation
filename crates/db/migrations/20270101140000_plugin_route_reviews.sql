-- Plan 507: a link can rely on a reviewed OAuth route change. Existing links
-- were granted for identical contracts and keep NULL, so nothing new is inferred.
ALTER TABLE plugin_credential_links ADD COLUMN route_review jsonb
    CONSTRAINT plugin_credential_links_route_review CHECK (
        route_review IS NULL OR coalesce(
            jsonb_typeof(route_review->'id') = 'string'
            AND jsonb_typeof(route_review->'access') = 'string'
            AND jsonb_typeof(route_review->'added') = 'array', false));

-- Dependent views keep reading this one. A reviewed link only works for the
-- access choice that the administrator saw.
CREATE OR REPLACE VIEW active_package_credentials AS
SELECT c.tenant_id,c.id,p.installation,r.recipe
FROM credentials c
JOIN plugin_versions p ON p.tenant_id=c.tenant_id AND p.enabled
JOIN LATERAL unnest(p.approved_types) r(recipe) ON true
WHERE c.plugin_contract IS NOT NULL AND
    (c.plugin_contract->>'installation'=p.installation::text AND c.type=r.recipe
     OR EXISTS (SELECT FROM plugin_credential_links l WHERE l.tenant_id=c.tenant_id
        AND l.credential_id=c.id AND l.installation=p.installation AND l.recipe=r.recipe AND l.revoked_at IS NULL
        AND (l.route_review IS NULL OR l.route_review->>'access'=c.public_meta->>'access')))
    AND (p.hosts_from_credentials AND NOT (p.credential_recipes->r.recipe->'definition' ? 'origin')
        OR coalesce(p.credential_recipes->r.recipe->'definition'->>'origin',c.public_meta->>'origin')
            = ANY(SELECT 'https://' || h FROM unnest(p.approved_hosts) h))
    AND (NOT (p.credential_recipes->r.recipe->'definition'->'auth' ? 'token_url')
        OR substring(p.credential_recipes->r.recipe->'definition'->'auth'->>'token_url'
            from '^[a-z][a-z0-9+.-]*://([^/?#:@]+)') = ANY(p.approved_hosts));
