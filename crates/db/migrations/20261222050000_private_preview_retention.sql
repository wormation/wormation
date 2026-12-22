CREATE INDEX runs_preview_expiry ON runs (created_at, id)
    WHERE agent_preview IS NOT NULL AND status IN ('succeeded','failed','cancelled');

-- A private preview must not become the last public run when retention deletes it.
CREATE OR REPLACE FUNCTION rustmation_keep_flow_activity() RETURNS trigger
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    INSERT INTO flow_activity AS a (tenant_id, flow_id, last_start, last_production_start)
    SELECT r.tenant_id, r.flow_id, max(r.started_at),
           max(r.started_at) FILTER (WHERE r.mode = 'trigger')
    FROM removed_runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
    WHERE r.started_at IS NOT NULL AND r.agent_preview IS NULL
    GROUP BY r.tenant_id, r.flow_id ORDER BY r.tenant_id, r.flow_id
    ON CONFLICT (tenant_id, flow_id) DO UPDATE
        SET last_start = greatest(a.last_start, excluded.last_start),
            last_production_start = greatest(a.last_production_start, excluded.last_production_start)
    WHERE excluded.last_start > a.last_start
       OR excluded.last_production_start > a.last_production_start
       OR (a.last_production_start IS NULL AND excluded.last_production_start IS NOT NULL);
    RETURN NULL;
END
$$;
