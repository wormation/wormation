-- Dedicated credentials must remain unavailable to ordinary nodes and tests,
-- even after the last binding is retired.
ALTER TABLE credentials ADD COLUMN protected_only boolean NOT NULL DEFAULT false;

CREATE TABLE plugin_http_bindings (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    installation uuid NOT NULL,
    digest bytea NOT NULL,
    kind text NOT NULL,
    action text NOT NULL,
    target jsonb NOT NULL CHECK (jsonb_typeof(target) = 'object'),
    auth uuid NOT NULL,
    source uuid,
    destination uuid,
    actor uuid NOT NULL,
    state text NOT NULL DEFAULT 'ready' CHECK (state IN ('ready','uncertain','filled','retired')),
    PRIMARY KEY (tenant_id,id),
    UNIQUE (tenant_id,destination),
    CHECK (auth <> source AND auth <> destination AND source <> destination)
);
CREATE INDEX plugin_http_bindings_install ON plugin_http_bindings(tenant_id,installation);

-- This ledger outlives run retention and version removal. The intent row is
-- committed before sending; a crash therefore cannot admit a second send.
CREATE TABLE plugin_http_dispatches (
    tenant_id uuid NOT NULL,
    binding uuid NOT NULL,
    run_id uuid NOT NULL,
    node_id text NOT NULL,
    item integer NOT NULL CHECK (item >= 0),
    attempt integer NOT NULL,
    dispatched_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    receipt jsonb,
    PRIMARY KEY (tenant_id,run_id,node_id,item),
    FOREIGN KEY (tenant_id,binding) REFERENCES plugin_http_bindings(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX plugin_http_pending ON plugin_http_dispatches(tenant_id,binding) WHERE receipt IS NULL;

CREATE TABLE plugin_http_audit (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    binding uuid NOT NULL,
    actor uuid NOT NULL,
    action text NOT NULL,
    outcome text NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
