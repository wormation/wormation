LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE kv_entries (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    manual boolean NOT NULL,
    key text COLLATE "C" NOT NULL CHECK (key ~ '^[A-Za-z0-9_][A-Za-z0-9_.:/-]{0,254}$'),
    value jsonb NOT NULL,
    bytes integer NOT NULL CHECK (bytes BETWEEN 1 AND 16384),
    revision uuid NOT NULL DEFAULT gen_random_uuid(),
    updated_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz,
    writer text NOT NULL CHECK (writer IN ('user','workflow')),
    PRIMARY KEY (tenant_id, manual, key)
) PARTITION BY LIST (tenant_id);
CREATE INDEX kv_expiry ON kv_entries (tenant_id,expires_at) WHERE expires_at IS NOT NULL;
CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE ON kv_entries
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();

DO $$
DECLARE part record;
BEGIN
    FOR part IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE i.inhparent='workflow_variables'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.kv_entries PARTITION OF kv_entries %s',
                       part.tenant_schema, part.bounds);
    END LOOP;
END
$$;
