CREATE TABLE plugin_network_rules (
    tenant_id uuid NOT NULL,
    installation uuid NOT NULL,
    origin text NOT NULL,
    ranges text[] NOT NULL CHECK (cardinality(ranges) BETWEEN 1 AND 32),
    enabled boolean NOT NULL,
    revision uuid NOT NULL DEFAULT gen_random_uuid(),
    PRIMARY KEY (tenant_id, installation, origin),
    UNIQUE (tenant_id, revision),
    FOREIGN KEY (tenant_id, installation)
        REFERENCES plugin_versions (tenant_id, installation) ON DELETE CASCADE
) PARTITION BY LIST (tenant_id);

DO $$
DECLARE part record;
BEGIN
    FOR part IN SELECT n.nspname, pg_get_expr(c.relpartbound,c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE i.inhparent='flows'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.plugin_network_rules PARTITION OF %I.plugin_network_rules %s',
            part.nspname,current_schema(),part.bounds);
    END LOOP;
END $$;
