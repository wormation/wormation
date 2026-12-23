-- One row per stored graph or portable artifact. Keep the key independent
-- of mutable state (publication, archive and queue transitions).
CREATE VIEW node_behavior_documents AS
SELECT tenant_id, 1 AS section, id, 0::bigint AS seq,
       CASE WHEN package_release_id IS NOT NULL THEN 'release-member'
            WHEN archived_at IS NOT NULL THEN 'archived'
            WHEN package_name IS NOT NULL THEN 'package-draft'
            ELSE 'draft' END AS source,
       draft_version::text AS revision, definition, NULL::text AS artifact, NULL::text AS digest
FROM flows
UNION ALL
SELECT v.tenant_id, 2, v.flow_id, v.version,
       CASE WHEN v.version=f.published_version THEN 'published' ELSE 'history' END,
       v.version::text, v.definition, NULL, NULL
FROM flow_versions v LEFT JOIN flows f ON (f.tenant_id,f.id)=(v.tenant_id,v.flow_id)
UNION ALL
SELECT tenant_id, 3, id, 0, 'run:' || status::text, flow_version::text, definition, NULL, NULL
FROM runs
UNION ALL
SELECT tenant_id, 4, id, 0, 'package', version, NULL, artifact, digest
FROM flow_package_releases WHERE NOT removed OR artifact <> ''
UNION ALL
SELECT tenant_id, 5, id, 0, 'listener', NULL, definition, NULL, NULL
FROM webhook_listeners WHERE definition IS NOT NULL AND expires_at > now();

-- Preserve the original buckets used by plugin removal. An outstanding test
-- listener can still enqueue its own snapshot, even after a new draft save.
CREATE OR REPLACE FUNCTION node_behavior_references(owner_id uuid)
RETURNS TABLE(source text, kind text, behavior bigint, uses bigint)
LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN d.section=1 THEN 'draft' ELSE d.source END,
           node->>'type', (node->>'behaviorVersion')::bigint, count(*)
    FROM node_behavior_documents d
    CROSS JOIN LATERAL (
        SELECT d.definition AS graph WHERE d.section<>4
        UNION ALL
        SELECT member->'definition'
        FROM jsonb_array_elements(NULLIF(d.artifact,'')::jsonb->'members') member
    ) graphs
    CROSS JOIN LATERAL jsonb_array_elements(graph->'nodes') node
    WHERE d.tenant_id=owner_id
    GROUP BY 1,2,3
$$;
