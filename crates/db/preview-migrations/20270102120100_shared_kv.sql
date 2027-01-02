-- Run only after stopping admission and the old fleet. SQLx wraps this in a transaction.
LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
LOCK TABLE runs, kv_entries, kv_reviewed IN ACCESS EXCLUSIVE MODE;
DO $$
BEGIN
    IF EXISTS (SELECT FROM runs WHERE status IN ('queued','running','waiting')
        AND (internal_table_access >= 3 OR definition::text ~ 'core\.kvStore|\mkv\s*\(')) THEN
        RAISE EXCEPTION 'Drain or cancel outstanding KV-capable runs before upgrading. See scripts/review-kv.sql';
    END IF;
    IF EXISTS (SELECT * FROM kv_pending_review EXCEPT SELECT * FROM kv_reviewed) THEN
        RAISE EXCEPTION 'Review Test-only keys and Live collisions with scripts/review-kv.sql before upgrading';
    END IF;
    DELETE FROM kv_entries WHERE expires_at <= statement_timestamp();
    DELETE FROM kv_entries t USING kv_entries l
        WHERE t.tenant_id=l.tenant_id AND t.key=l.key AND t.manual AND NOT l.manual;
END $$;
DROP VIEW kv_pending_review;
DROP TABLE kv_reviewed;
ALTER TABLE kv_entries DROP CONSTRAINT kv_entries_pkey;
ALTER TABLE kv_entries DROP COLUMN manual,
    ADD COLUMN temporal_kind text CHECK (temporal_kind IS NULL OR
        (temporal_kind IN ('date','datetime') AND jsonb_typeof(value)='string')),
    ADD PRIMARY KEY (tenant_id,key);

-- A queue claim is common to PostgreSQL and external dispatchers. Old workers
-- advertised core.kvStore@1 too, but cannot interpret a typed Set safely.
CREATE FUNCTION guard_shared_kv_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.shared_kv', true) IS DISTINCT FROM '1' THEN
        RAISE EXCEPTION 'A shared KV Store run requires an upgraded worker';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER shared_kv_claim BEFORE UPDATE OF status ON runs
    FOR EACH ROW WHEN (NEW.status='running' AND NEW.internal_table_access >= 3)
    EXECUTE FUNCTION guard_shared_kv_claim();
