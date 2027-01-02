-- SQLx runs the entire cutover in one transaction. Normal scheduling and
-- lease recovery resume existing runs; never rewrite their state or snapshots.
LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
LOCK TABLE runs, kv_entries IN ACCESS EXCLUSIVE MODE;

-- Only development databases that stopped at the former review step have these.
DROP VIEW IF EXISTS kv_pending_review;
DROP TABLE IF EXISTS kv_reviewed;

-- Recovery only: no runtime fallback, including after a Live key expires.
CREATE TABLE kv_upgrade_conflicts (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    key text COLLATE "C" NOT NULL,
    value jsonb NOT NULL,
    bytes integer NOT NULL CHECK (bytes BETWEEN 1 AND 16384),
    revision uuid NOT NULL,
    updated_at timestamptz NOT NULL,
    expires_at timestamptz,
    writer text NOT NULL CHECK (writer IN ('user','workflow')),
    PRIMARY KEY (tenant_id, key)
) PARTITION BY LIST (tenant_id);
CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE ON kv_upgrade_conflicts
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();

DO $$
DECLARE
    part record;
    cutoff timestamptz := statement_timestamp();
    expired bigint;
    conflicts bigint;
    promoted bigint;
BEGIN
    FOR part IN
        SELECT n.nspname, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE i.inhparent='kv_entries'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.kv_upgrade_conflicts PARTITION OF kv_upgrade_conflicts %s',
                       part.nspname, part.bounds);
    END LOOP;

    -- An already consolidated preview database may contain typed values.
    IF NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid='kv_entries'::regclass
                   AND attname='manual' AND NOT attisdropped) THEN
        RETURN;
    END IF;

    DELETE FROM kv_entries WHERE expires_at <= cutoff;
    GET DIAGNOSTICS expired = ROW_COUNT;
    WITH displaced AS (
        DELETE FROM kv_entries t USING kv_entries l
        WHERE t.tenant_id=l.tenant_id AND t.key=l.key AND t.manual AND NOT l.manual
        RETURNING t.tenant_id,t.key,t.value,t.bytes,t.revision,t.updated_at,t.expires_at,t.writer
    )
    INSERT INTO kv_upgrade_conflicts (tenant_id,key,value,bytes,revision,updated_at,expires_at,writer)
        SELECT * FROM displaced;
    GET DIAGNOSTICS conflicts = ROW_COUNT;
    SELECT count(*) INTO promoted FROM kv_entries WHERE manual;

    ALTER TABLE kv_entries DROP CONSTRAINT kv_entries_pkey;
    ALTER TABLE kv_entries DROP COLUMN manual,
        ADD COLUMN temporal_kind text CHECK (temporal_kind IS NULL OR
            (temporal_kind IN ('date','datetime') AND jsonb_typeof(value)='string')),
        ADD PRIMARY KEY (tenant_id,key);
    RAISE NOTICE 'Shared KV: % Test-only keys promoted, % conflicts archived, % expired rows removed',
        promoted, conflicts, expired;
END $$;

CREATE OR REPLACE FUNCTION guard_shared_kv_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.shared_kv', true) IS DISTINCT FROM '1' THEN
        RAISE EXCEPTION 'A shared KV Store run requires an upgraded worker';
    END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS shared_kv_claim ON runs;
CREATE TRIGGER shared_kv_claim BEFORE UPDATE OF status ON runs
    FOR EACH ROW WHEN (NEW.status='running' AND NEW.internal_table_access >= 3)
    EXECUTE FUNCTION guard_shared_kv_claim();
