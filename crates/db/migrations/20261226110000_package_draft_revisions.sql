LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

-- This row survives draft deletion. It also serializes creation with discard
-- when there is no flow_packages row to lock. Existing drafts start tracking
-- their revision on first discard.
CREATE TABLE package_draft_revisions (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name text NOT NULL,
    last_discarded bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, name)
) PARTITION BY LIST (tenant_id);

DO $$
DECLARE
    part record;
BEGIN
    FOR part IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE i.inhparent = 'flow_packages'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.package_draft_revisions PARTITION OF package_draft_revisions %s',
                       part.tenant_schema, part.bounds);
    END LOOP;
END
$$;
