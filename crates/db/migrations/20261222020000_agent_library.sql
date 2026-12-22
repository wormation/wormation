ALTER TABLE agent_skills
    ADD COLUMN version integer NOT NULL DEFAULT 1,
    ADD COLUMN purposes jsonb NOT NULL DEFAULT '{}';

-- A pin may be stored as a native array or as JSON text in older definitions.
-- Only inspect current drafts and published snapshots, never historical versions.
CREATE VIEW agent_skill_usage AS
SELECT f.tenant_id, f.id AS flow_id, f.name AS flow_name,
       n->>'id' AS node_id, coalesce(nullif(n->>'name',''),n->>'id') AS node_name,
       v.version=f.draft_version AS draft,
       coalesce(v.version=f.published_version,false) AS published,
       s.name, s.revision, s.id
FROM flows f
JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id
    AND v.version IN (f.draft_version,f.published_version)
CROSS JOIN LATERAL jsonb_array_elements(v.definition->'nodes') n
CROSS JOIN LATERAL (SELECT n->'config'->>'skills' AS raw) cfg
CROSS JOIN LATERAL jsonb_array_elements(
    CASE WHEN n->>'type'='ai.agent' AND pg_input_is_valid(cfg.raw,'jsonb')
         THEN CASE WHEN jsonb_typeof(cfg.raw::jsonb)='array' THEN cfg.raw::jsonb END END
) pin
JOIN agent_skills s ON s.tenant_id=f.tenant_id AND s.revision>0
    AND s.id=CASE WHEN pg_input_is_valid(pin->>'id','uuid') THEN (pin->>'id')::uuid END;
