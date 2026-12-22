-- Only reviewed automatic tools have entries. The catalogue itself is transient.
ALTER TABLE credentials ADD COLUMN mcp_automatic jsonb DEFAULT '{}';
CREATE FUNCTION mcp_contract(tool jsonb) RETURNS text LANGUAGE sql STABLE STRICT AS $$
    SELECT encode(sha256(convert_to(jsonb_build_array(tool->'description',tool->'schema')::text,'UTF8')),'hex')
$$;
ALTER TABLE credential_jobs DROP CONSTRAINT credential_jobs_kind_check,
    ADD CONSTRAINT credential_jobs_kind_check CHECK (kind IN
        ('test','draft_test','oauth_exchange','models','database_catalog','mcp_tools','plugin_choices','webhook_verifier','mcp_try')),
    ADD COLUMN mcp_call jsonb,
    ADD COLUMN mcp_protocol text;

-- A Try request is never reclaimable, including during a rolling upgrade.
ALTER TABLE credential_jobs ADD CONSTRAINT mcp_try_once CHECK (kind <> 'mcp_try' OR attempts <= 1);

CREATE VIEW agent_mcp_bindings AS
SELECT f.tenant_id, f.id AS flow_id, f.name AS flow_name,
       n->>'id' AS node_id, coalesce(nullif(n->>'name',''),n->>'id') AS node_name,
       v.version=f.draft_version AS draft,
       coalesce(v.version=f.published_version,false) AS published, tool
FROM flows f
JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id
    AND v.version IN (f.draft_version,f.published_version)
CROSS JOIN LATERAL jsonb_array_elements(v.definition->'nodes') n
CROSS JOIN LATERAL (SELECT n->'config'->>'tools' AS raw) cfg
CROSS JOIN LATERAL jsonb_array_elements(
    CASE WHEN n->>'type'='ai.agent' AND pg_input_is_valid(cfg.raw,'jsonb')
         THEN CASE WHEN jsonb_typeof(cfg.raw::jsonb)='array' THEN cfg.raw::jsonb END END
) tool
WHERE tool->>'kind'='mcp' AND tool->'pinned'='true'::jsonb;
