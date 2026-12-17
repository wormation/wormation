-- users.tenant_id records the original workspace, not a membership. Keep the
-- installation identity when that workspace goes away. Never grant membership
-- in the fallback tenant. Authentication uses memberships, not this field.
DROP TRIGGER check_recovery_gate ON users;
ALTER TABLE users DROP CONSTRAINT users_tenant_id_fkey,
    ADD CONSTRAINT users_tenant_id_fkey FOREIGN KEY (tenant_id) REFERENCES tenants(id) ON DELETE RESTRICT;

-- This function runs only inside the confirming transaction. Resolve the
-- namespace by the partition bound, never by interpolating a supplied slug.
CREATE FUNCTION remove_recovery_tenant(target uuid, operation_id uuid) RETURNS void
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
DECLARE
    ns oid;
    schema_name name;
    bound text := format('FOR VALUES IN (%L)',target);
    rel record;
    backing text;
BEGIN
    IF target='00000000-0000-0000-0000-000000000001' OR NOT EXISTS (
        SELECT FROM recovery_operations o JOIN recovery_gates g ON g.operation=o.id
        WHERE g.subject=target AND o.source_id=target AND o.id=operation_id
        AND o.purpose='delete' AND o.phase='ready'
        AND least(g.deadline,o.expires_at)>clock_timestamp() FOR UPDATE OF g,o
    ) THEN RAISE EXCEPTION 'missing live deletion gate'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('rustmation.tenant_schema_names',0));
    SELECT n.oid,n.nspname INTO STRICT ns,schema_name
    FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
    JOIN pg_namespace n ON n.oid=c.relnamespace
    WHERE i.inhparent='flows'::regclass AND pg_get_expr(c.relpartbound,c.oid)=bound
      AND n.nspname LIKE 'tenant\_%' AND n.oid<>current_schema()::regnamespace
      AND n.nspowner=c.relowner;
    IF EXISTS (SELECT FROM pg_class c WHERE c.relnamespace=ns AND c.relkind='r'
        AND NOT (c.relispartition AND pg_get_expr(c.relpartbound,c.oid)=bound)
        AND NOT EXISTS (SELECT FROM internal_tables t WHERE t.tenant_id=target
            AND c.relname='it_'||replace(t.id::text,'-',''))) THEN
        RAISE EXCEPTION 'unexpected relation in tenant schema';
    END IF;

    -- Other writers cannot observe this release until commit. On rollback
    -- the original gate is still held and can be cancelled by the caller.
    UPDATE recovery_gates SET operation=NULL,deadline=NULL WHERE subject=target;
    UPDATE users SET tenant_id='00000000-0000-0000-0000-000000000001' WHERE tenant_id=target;
    DELETE FROM sessions WHERE oidc_tenant=target OR (tenant_id=target AND csrf_hash IS NULL);
    UPDATE sessions SET tenant_id=NULL WHERE tenant_id=target;
    SELECT string_agg(format('%I.%I',schema_name,c.relname),',') INTO backing
        FROM pg_class c JOIN internal_tables t ON c.relname='it_'||replace(t.id::text,'-','')
        WHERE t.tenant_id=target AND c.relnamespace=ns AND NOT c.relispartition AND c.relkind='r';
    IF backing IS NOT NULL THEN EXECUTE 'DROP TABLE '||backing||' RESTRICT'; END IF;
    DELETE FROM internal_table_columns WHERE tenant_id=target;
    DELETE FROM flow_package_entries WHERE tenant_id=target;
    DELETE FROM runs WHERE tenant_id=target;
    DELETE FROM flows WHERE tenant_id=target;
    DELETE FROM plugin_sources WHERE tenant_id=target;
    DELETE FROM plugin_marketplace_instances WHERE tenant_id=target;
    DELETE FROM credentials WHERE tenant_id=target;
    DELETE FROM secret_references WHERE tenant_id=target;
    DELETE FROM run_event_outbox WHERE tenant_id=target;
    DELETE FROM tenants WHERE id=target;
    IF NOT FOUND THEN RAISE EXCEPTION 'missing tenant'; END IF;
    SET CONSTRAINTS ALL IMMEDIATE;
    -- Detach first so PostgreSQL keeps the parent foreign keys intact.
    FOR rel IN SELECT p.oid::regclass AS parent,c.oid::regclass AS child
        FROM pg_class c JOIN pg_inherits i ON i.inhrelid=c.oid JOIN pg_class p ON p.oid=i.inhparent
        WHERE c.relnamespace=ns AND c.relkind='r' AND c.relispartition
        AND p.relnamespace=current_schema()::regnamespace AND pg_get_expr(c.relpartbound,c.oid)=bound
        ORDER BY p.relname
    LOOP
        EXECUTE format('ALTER TABLE %s DETACH PARTITION %s',rel.parent,rel.child);
        EXECUTE format('DROP TABLE %s RESTRICT',rel.child);
    END LOOP;
    EXECUTE format('DROP SCHEMA %I RESTRICT',schema_name);
END;
$$;
