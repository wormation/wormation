-- Do not turn a single plugin's exception into live access for every plugin.
CREATE TABLE tenant_network_allowlist (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    cidr text NOT NULL,
    description text NOT NULL CHECK (length(description) <= 200),
    enabled boolean NOT NULL DEFAULT false,
    revision uuid NOT NULL DEFAULT gen_random_uuid(),
    PRIMARY KEY (tenant_id, cidr),
    UNIQUE (tenant_id, revision)
) PARTITION BY LIST (tenant_id);

DO $$
DECLARE part record;
BEGIN
    FOR part IN SELECT n.nspname, pg_get_expr(c.relpartbound,c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE i.inhparent='flows'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.tenant_network_allowlist PARTITION OF %I.tenant_network_allowlist %s',
            part.nspname,current_schema(),part.bounds);
    END LOOP;
END $$;

INSERT INTO tenant_network_allowlist (tenant_id, cidr, description)
SELECT DISTINCT tenant_id, unnest(ranges), 'Imported from a plugin rule. Review before enabling for this tenant.'
FROM plugin_network_rules;
DROP TABLE plugin_network_rules;
