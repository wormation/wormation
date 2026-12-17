-- Installation state survives deletion of the source tenant. No archive bytes,
-- credentials or session tokens belong in the operation journal.
CREATE TABLE recovery_operations (
    id uuid PRIMARY KEY,
    source_id uuid,
    destination_id uuid,
    actor_id uuid NOT NULL,
    session_digest bytea NOT NULL CHECK (octet_length(session_digest)=32),
    purpose text NOT NULL CHECK (purpose IN ('backup','restore','delete')),
    phase text NOT NULL CHECK (phase IN
        ('capturing','uploading','validating','ready','restoring','completed','cancelled','failed','expired')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    received bigint NOT NULL DEFAULT 0 CHECK (received>=0),
    digest bytea CHECK (octet_length(digest)=32),
    preview jsonb,
    failure_code text
);
CREATE INDEX recovery_operations_expiry ON recovery_operations(expires_at)
    WHERE phase NOT IN ('completed','cancelled','failed','expired');

-- A dedicated row avoids upgrading locks on tenants during ordinary FK checks.
-- Writers hold SHARE to transaction end. Acquisition takes UPDATE before
-- checking blockers in a subsequent statement at READ COMMITTED.
CREATE TABLE recovery_gates (
    subject uuid PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    operation uuid UNIQUE REFERENCES recovery_operations(id),
    deadline timestamptz,
    CHECK ((operation IS NULL) = (deadline IS NULL))
);
INSERT INTO recovery_gates(subject) SELECT id FROM tenants;

CREATE FUNCTION provision_recovery_gate() RETURNS trigger
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    INSERT INTO recovery_gates(subject) VALUES (NEW.id);
    RETURN NEW;
END;
$$;
CREATE TRIGGER a_provision_recovery_gate AFTER INSERT ON tenants
    FOR EACH ROW EXECUTE FUNCTION provision_recovery_gate();

CREATE FUNCTION check_recovery_gate() RETURNS trigger
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
DECLARE
    target uuid;
    frozen boolean;
BEGIN
    IF TG_TABLE_NAME='tenants' THEN
        target := OLD.id;
    ELSIF TG_OP='DELETE' THEN
        target := OLD.tenant_id;
    ELSE
        target := NEW.tenant_id;
        IF TG_OP='UPDATE' AND OLD.tenant_id IS DISTINCT FROM target THEN
            RAISE EXCEPTION 'cannot move tenant data between tenants';
        END IF;
    END IF;
    IF target IS NOT NULL THEN
        SELECT deadline > clock_timestamp() INTO frozen
        FROM recovery_gates WHERE subject=target FOR SHARE;
        IF frozen THEN
            RAISE EXCEPTION 'tenant temporarily frozen for recovery' USING ERRCODE='55P03';
        END IF;
    END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER check_recovery_gate BEFORE UPDATE OR DELETE ON tenants
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();

-- Parent triggers propagate to existing and future partitions. Physical user
-- tables are independent relations; install the same fence on those as well.
DO $$
DECLARE
    relation regclass;
BEGIN
    FOR relation IN
        SELECT c.oid::regclass
        FROM pg_class c JOIN pg_attribute a ON a.attrelid=c.oid
        WHERE c.relnamespace=current_schema()::regnamespace
          AND c.relkind IN ('r','p') AND NOT c.relispartition
          AND a.attname='tenant_id' AND a.atttypid='uuid'::regtype
          AND c.relname NOT IN ('sessions','audit_events','api_tokens','oidc_requests')
        UNION ALL
        SELECT backing.oid::regclass
        FROM internal_tables t JOIN pg_class c ON c.oid=t.tableoid
        JOIN pg_class backing ON backing.relnamespace=c.relnamespace AND backing.relkind='r'
            AND backing.relname='it_' || replace(t.id::text,'-','')
    LOOP
        EXECUTE format('CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE
            ON %s FOR EACH ROW EXECUTE FUNCTION check_recovery_gate()',relation);
    END LOOP;
END;
$$;
