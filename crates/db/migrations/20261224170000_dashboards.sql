LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

CREATE TABLE dashboards (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 120),
    description text NOT NULL DEFAULT '' CHECK (char_length(description) <= 500),
    revision integer NOT NULL DEFAULT 1,
    definition jsonb NOT NULL,
    created_by uuid,
    updated_by uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
) PARTITION BY LIST (tenant_id);

CREATE INDEX dashboards_name ON dashboards (tenant_id, lower(name), id);
CREATE INDEX dashboards_updated ON dashboards (tenant_id, updated_at DESC, id);

CREATE TABLE dashboard_credentials (
    tenant_id uuid NOT NULL,
    dashboard_id uuid NOT NULL,
    credential_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, dashboard_id, credential_id),
    FOREIGN KEY (tenant_id, dashboard_id) REFERENCES dashboards (tenant_id, id) ON DELETE CASCADE
) PARTITION BY LIST (tenant_id);

CREATE INDEX dashboard_credentials_credential ON dashboard_credentials (tenant_id, credential_id);

-- Shared worker queue for external database dashboard queries.
-- Excluded from tenant backups and cleaned up after 10 minutes.
CREATE TABLE dashboard_queries (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    dashboard_id uuid,
    panel_id uuid NOT NULL,
    panel_revision integer NOT NULL DEFAULT 0,
    credential_id uuid NOT NULL,
    credential_version timestamptz NOT NULL,
    cache_key text NOT NULL,
    request jsonb NOT NULL,
    status text NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'expired')),
    result jsonb,
    error_kind text,
    error_message text,
    worker_id text,
    created_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    completed_at timestamptz,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '30 seconds',
    result_expires_at timestamptz NOT NULL DEFAULT now() + interval '10 minutes'
);

CREATE INDEX dashboard_queries_queue ON dashboard_queries (created_at, id)
    WHERE status = 'queued';
CREATE INDEX dashboard_queries_running_credential ON dashboard_queries (credential_id)
    WHERE status = 'running';
CREATE INDEX dashboard_queries_cache ON dashboard_queries (tenant_id, cache_key, created_at DESC);
CREATE INDEX dashboard_queries_cleanup ON dashboard_queries (result_expires_at);

-- New tenants discover these partitioned parents via rustmation_create_tenant_schema.
DO $$
DECLARE
    app_schema name := current_schema();
    part record;
    parent text;
BEGIN
    FOR part IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE i.inhparent = format('%I.flows', app_schema)::regclass
    LOOP
        FOREACH parent IN ARRAY ARRAY['dashboards', 'dashboard_credentials']
        LOOP
            EXECUTE format('CREATE TABLE %I.%I PARTITION OF %I.%I %s',
                part.tenant_schema, parent, app_schema, parent, part.bounds);
        END LOOP;
    END LOOP;
END
$$;
