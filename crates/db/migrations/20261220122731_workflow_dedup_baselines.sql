LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

-- A single last value per stream, independent of the set of previously seen keys.
CREATE TABLE workflow_dedup_baselines (
    tenant_id uuid NOT NULL,
    flow_id uuid NOT NULL,
    node_id text NOT NULL,
    manual boolean NOT NULL,
    generation integer NOT NULL CHECK (generation > 0),
    digest bytea NOT NULL CHECK (octet_length(digest) = 32),
    PRIMARY KEY (tenant_id, flow_id, node_id, manual, generation),
    FOREIGN KEY (tenant_id, flow_id) REFERENCES flows (tenant_id, id) ON DELETE CASCADE
) PARTITION BY LIST (tenant_id);

DO $$
DECLARE
    app_schema name := current_schema();
    part record;
BEGIN
    FOR part IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE i.inhparent = format('%I.flows', app_schema)::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.workflow_dedup_baselines PARTITION OF %I.workflow_dedup_baselines %s',
            part.tenant_schema, app_schema, part.bounds);
    END LOOP;
END
$$;
