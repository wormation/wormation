-- An interrupted tenant backup/deletion can leave a live write fence after
-- the old fleet stops. Respect its deadline before the cutover takes exclusive
-- table locks. Never release a tenant's gate or confirm a deletion here.
DO $$
DECLARE
    until_at timestamptz;
BEGIN
    IF NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid='kv_entries'::regclass
                   AND attname='manual' AND NOT attisdropped) THEN
        RETURN;
    END IF;
    SELECT max(g.deadline) INTO until_at FROM recovery_gates g
    WHERE g.deadline > clock_timestamp()
      AND EXISTS (SELECT FROM kv_entries k WHERE k.tenant_id=g.subject);
    IF until_at IS NOT NULL THEN
        RAISE NOTICE 'Shared KV: waiting for tenant recovery leases until %', until_at;
        PERFORM pg_sleep_until(until_at);
    END IF;
END $$;
