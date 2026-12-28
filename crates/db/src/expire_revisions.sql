WITH targets AS MATERIALIZED (
    SELECT p.tenant_id,p.flow_id,v.version FROM history_policy p
    JOIN flows f ON f.tenant_id=p.tenant_id AND f.id=p.flow_id
    CROSS JOIN LATERAL revision_candidates(p.tenant_id, p.flow_id, (p.limits->>'revisions')::int,
        f.draft_version, f.published_version, $1) v
    WHERE NOT p.legacy AND p.limits->>'revisions' IS NOT NULL
        AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=p.tenant_id AND g.deadline>statement_timestamp())
    ORDER BY p.tenant_id,p.flow_id,v.version LIMIT $1
), owners AS MATERIALIZED (
    SELECT f.tenant_id,f.id,f.draft_version,f.published_version FROM flows f
    JOIN (SELECT DISTINCT tenant_id,flow_id FROM targets) t ON t.tenant_id=f.tenant_id AND t.flow_id=f.id
    ORDER BY f.tenant_id,f.id FOR UPDATE OF f SKIP LOCKED
), locked AS (
    SELECT v.tenant_id,v.flow_id,v.version FROM targets t JOIN owners f ON f.tenant_id=t.tenant_id AND f.id=t.flow_id
    JOIN flow_versions v ON v.tenant_id=t.tenant_id AND v.flow_id=t.flow_id AND v.version=t.version
    WHERE v.version<>f.draft_version AND v.version IS DISTINCT FROM f.published_version
    FOR UPDATE OF v SKIP LOCKED
)
DELETE FROM flow_versions v USING locked l WHERE (v.tenant_id,v.flow_id,v.version)=(l.tenant_id,l.flow_id,l.version)
