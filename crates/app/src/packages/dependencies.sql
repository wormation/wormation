-- Mirror delete_release, keeping just identifiers until the page is known.
-- A saved caller graph and one or more dispatched calls count as one caller.
WITH snapshots AS (
    SELECT id FROM flow_package_releases
    WHERE tenant_id=$1 AND (id=$2 OR deployment_of=$2)
), pins AS MATERIALIZED (
    SELECT 'packages' AS kind, id, NULL::bigint AS revision, created_at
    FROM flow_package_releases
    WHERE tenant_id=$1 AND id<>$2 AND NOT is_test AND NOT removed AND summary @> $3
    UNION ALL
    SELECT 'drafts', id, NULL, NULL FROM flows
    WHERE tenant_id=$1 AND package_release_id IS NULL AND definition @> $4
    UNION ALL
    SELECT 'revisions', v.flow_id, v.version, v.created_at
    FROM flow_versions v JOIN flows f ON f.tenant_id=v.tenant_id AND f.id=v.flow_id
    WHERE v.tenant_id=$1 AND f.package_release_id IS DISTINCT FROM $2 AND v.definition @> $4
    UNION ALL
    SELECT CASE WHEN r.agent_preview IS NOT NULL THEN 'private'
                WHEN f.package_release_id IN (SELECT id FROM snapshots) THEN
                    CASE WHEN r.status IN ('succeeded','failed','cancelled') THEN 'completed' ELSE 'active' END
                ELSE 'callers' END, r.id, NULL, r.created_at
    FROM runs r JOIN flows f ON f.tenant_id=r.tenant_id AND f.id=r.flow_id
    WHERE r.tenant_id=$1 AND (
        f.package_release_id IN (SELECT id FROM snapshots)
        OR r.id IN (SELECT parent_run_id FROM subflow_calls
                    WHERE tenant_id=$1 AND package_release_id IN (SELECT id FROM snapshots))
        OR r.definition @> $4
    )
), totals AS (
    SELECT kind, count(*) AS n FROM pins GROUP BY kind
), selected AS (
    SELECT coalesce(nullif($5,''), (SELECT kind FROM totals
        ORDER BY array_position(ARRAY['packages','drafts','revisions','callers','active','completed','private'],kind)
        LIMIT 1), '') AS kind
), page AS MATERIALIZED (
    SELECT p.* FROM pins p JOIN selected USING(kind)
    WHERE p.kind <> 'private'
    ORDER BY created_at,id,revision LIMIT $6 OFFSET $7
), details AS (
    SELECT p.id, p.revision, p.created_at,
           coalesce(base.name || '@' || base.version, v.name, f.name) AS name,
           f.id AS flow_id, r.id AS run_id, r.status,
           CASE WHEN d.id IS NOT NULL THEN coalesce(d.deployment_number,1) END AS deployment_number,
           parent.id AS parent_run_id, owner.id AS parent_flow_id, owner.name AS parent_name,
           (SELECT node #>> '{config,target,entry}' FROM jsonb_array_elements(parent.definition->'nodes') node
            WHERE node->>'id'=r.parent_node_id AND node->>'type'=$8 LIMIT 1) AS entry
    FROM page p
    LEFT JOIN runs r ON r.tenant_id=$1 AND r.id=p.id AND p.kind IN ('callers','active','completed')
    LEFT JOIN flows f ON f.tenant_id=$1 AND f.id=coalesce(r.flow_id,p.id) AND p.kind<>'packages'
    LEFT JOIN flow_versions v ON v.tenant_id=$1 AND v.flow_id=f.id AND v.version=p.revision
    LEFT JOIN flow_package_releases d ON d.tenant_id=$1
        AND d.id=CASE WHEN p.kind='packages' THEN p.id ELSE f.package_release_id END
    LEFT JOIN flow_package_releases base ON base.tenant_id=$1 AND base.id=coalesce(d.deployment_of,d.id)
        AND p.kind='packages'
    LEFT JOIN runs parent ON parent.tenant_id=$1 AND parent.id=r.parent_run_id AND parent.agent_preview IS NULL
    LEFT JOIN flows owner ON owner.tenant_id=$1 AND owner.id=parent.flow_id
)
SELECT coalesce((SELECT jsonb_object_agg(kind,n) FROM totals),'{}'), selected.kind,
       coalesce((SELECT jsonb_agg(to_jsonb(details) ORDER BY created_at,id,revision) FROM details),'[]')
FROM selected
