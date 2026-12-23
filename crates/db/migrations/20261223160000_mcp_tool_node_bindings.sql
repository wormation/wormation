-- MCP Tool Call pins one tool in its own configuration (plan 349).
CREATE OR REPLACE VIEW agent_mcp_bindings AS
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
         THEN CASE WHEN jsonb_typeof(cfg.raw::jsonb)='array' THEN cfg.raw::jsonb END
         WHEN n->>'type'='integration.mcpTool' AND n->'config'->'tool'->>'name' IS NOT NULL
         THEN jsonb_build_array(jsonb_build_object(
             'kind','mcp','pinned',true,'name',n->'config'->'tool'->'name',
             'remoteTool',n->'config'->'tool'->'name','credential',n->'config'->'credential',
             'description',n->'config'->'tool'->'description','schema',n->'config'->'tool'->'schema')) END
) tool
WHERE tool->>'kind'='mcp' AND tool->'pinned'='true'::jsonb;
