-- Stage 0: age and count. Capture boundary keys with index probes; do not
-- rank or fetch definitions. Stages 1/2: flow then tenant byte targets.
WITH candidates AS (
    (SELECT tenant_id,flow_id,id,created_at AS priority FROM runs
     WHERE $2=0 AND agent_preview IS NOT NULL AND created_at<=now()-interval '24 hours'
       AND status IN ('succeeded','failed','cancelled')
     ORDER BY created_at,id LIMIT $1)
    UNION ALL
    SELECT p.tenant_id,p.flow_id,r.id,r.finished_at AS priority
    FROM history_policy p
    CROSS JOIN LATERAL (
        SELECT NULL::boolean AS success,p.retention_days AS days,p.max_runs_per_flow AS cap WHERE p.legacy
        UNION ALL SELECT true,(p.limits->>'successDays')::int,(p.limits->>'successCount')::int WHERE NOT p.legacy
        UNION ALL SELECT false,(p.limits->>'failureDays')::int,(p.limits->>'failureCount')::int WHERE NOT p.legacy
    ) pool
    CROSS JOIN LATERAL (
        (SELECT id,finished_at FROM runs
         WHERE tenant_id=p.tenant_id AND flow_id=p.flow_id AND agent_preview IS NULL
           AND status IN ('succeeded','failed','cancelled')
           AND (pool.success IS NULL OR (status='succeeded')=pool.success)
           AND finished_at < now()-make_interval(days=>least(pool.days,100000000))
         ORDER BY finished_at,id LIMIT $1)
        UNION ALL
        (SELECT id,finished_at FROM runs
         WHERE tenant_id=p.tenant_id AND flow_id=p.flow_id AND agent_preview IS NULL
           AND status IN ('succeeded','failed','cancelled')
           AND (pool.success IS NULL OR (status='succeeded')=pool.success)
         ORDER BY created_at DESC,id DESC OFFSET pool.cap LIMIT $1)
    ) r WHERE $2=0
    UNION ALL
    SELECT scopes.tenant_id,old.flow_id,old.id,old.created_at FROM (
        SELECT p.tenant_id,CASE WHEN $2=1 THEN p.flow_id END AS flow_id,
            sum(u.bytes)-CASE WHEN $2=1 THEN (p.limits->>'flowMB')::bigint*1000000
                ELSE (p.limits->>'tenantGB')::bigint*1000000000 END AS excess
        FROM history_policy p JOIN snapshot_usage u USING(tenant_id,flow_id)
        WHERE $2 IN (1,2) AND NOT p.legacy
          AND NOT EXISTS (SELECT FROM runs pending WHERE pending.tenant_id=p.tenant_id
              AND pending.status IN ('succeeded','failed','cancelled') AND pending.snapshot_bytes IS NULL)
        GROUP BY 1,2,CASE WHEN $2=1 THEN (p.limits->>'flowMB')::bigint*1000000
                ELSE (p.limits->>'tenantGB')::bigint*1000000000 END
    ) scopes CROSS JOIN LATERAL (
        SELECT prefix.*,sum(snapshot_bytes) OVER (ORDER BY created_at,id)-snapshot_bytes AS prior
        FROM (SELECT r.id,r.flow_id,r.created_at,r.snapshot_bytes FROM runs r
            JOIN flows f ON f.tenant_id=r.tenant_id AND f.id=r.flow_id
            WHERE r.tenant_id=scopes.tenant_id AND f.package_name IS NULL
              AND (scopes.flow_id IS NULL OR r.flow_id=scopes.flow_id)
              AND r.status IN ('succeeded','failed','cancelled')
            ORDER BY r.created_at,r.id LIMIT $1) prefix
    ) old WHERE scopes.excess>0 AND old.prior<scopes.excess
), batch AS MATERIALIZED (
    SELECT DISTINCT tenant_id,flow_id,id,priority FROM candidates
    WHERE NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=candidates.tenant_id AND g.deadline>statement_timestamp())
    ORDER BY priority,id LIMIT $1
), owners AS MATERIALIZED (
    SELECT f.tenant_id,f.id FROM flows f
    JOIN (SELECT DISTINCT tenant_id,flow_id FROM batch) b ON f.tenant_id=b.tenant_id AND f.id=b.flow_id
    ORDER BY f.tenant_id,f.id FOR KEY SHARE OF f SKIP LOCKED
), locked AS MATERIALIZED (
    SELECT r.tenant_id,r.id FROM batch b JOIN owners f ON f.tenant_id=b.tenant_id AND f.id=b.flow_id
    JOIN runs r ON r.tenant_id=b.tenant_id AND r.id=b.id
    WHERE r.status IN ('succeeded','failed','cancelled')
    ORDER BY b.priority,b.id FOR UPDATE OF r SKIP LOCKED
), deleted AS (
    DELETE FROM runs r USING locked l WHERE r.tenant_id=l.tenant_id AND r.id=l.id
      AND ($2=0 OR (SELECT count(*) FROM locked)=(SELECT count(*) FROM batch))
    RETURNING r.tenant_id,r.id,r.flow_id,r.created_at,r.trigger,r.status,
              (extract(epoch FROM r.finished_at-r.started_at)*1000000)::bigint AS duration_us,
              r.agent_preview IS NULL AS public_execution
), recorded AS (
    INSERT INTO execution_facts
    SELECT tenant_id,id,flow_id,created_at,trigger,status,duration_us FROM deleted WHERE public_execution
)
SELECT count(*) FROM deleted
