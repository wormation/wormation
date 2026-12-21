LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

CREATE TABLE webhook_verifiers (
    tenant_id uuid NOT NULL,
    credential_id uuid NOT NULL,
    reference_id uuid NOT NULL,
    verifier text,
    resolved_at timestamptz,
    last_attempt_at timestamptz NOT NULL DEFAULT now(),
    result text,
    retry_after timestamptz,
    mismatch_refreshed_at timestamptz,
    PRIMARY KEY (tenant_id, credential_id),
    FOREIGN KEY (tenant_id, credential_id) REFERENCES credentials (tenant_id, id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, reference_id) REFERENCES secret_references (tenant_id, id) ON DELETE CASCADE,
    CHECK ((verifier IS NULL) = (resolved_at IS NULL))
) PARTITION BY LIST (tenant_id);

DO $$
DECLARE
    app_schema name := current_schema();
    partition record;
BEGIN
    FOR partition IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE i.inhparent = format('%I.flows', app_schema)::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.webhook_verifiers PARTITION OF %I.webhook_verifiers %s',
            partition.tenant_schema, app_schema, partition.bounds);
    END LOOP;
END
$$;

ALTER TABLE credential_jobs
    DROP CONSTRAINT credential_jobs_kind_check,
    ADD CONSTRAINT credential_jobs_kind_check CHECK (kind IN
        ('test','draft_test','oauth_exchange','models','database_catalog','mcp_tools','plugin_choices','webhook_verifier'));

CREATE UNIQUE INDEX credential_webhook_verifier_pending
    ON credential_jobs (tenant_id, credential_id)
    WHERE kind = 'webhook_verifier' AND status IN ('queued', 'running');

DO $$
BEGIN
    IF to_regprocedure('check_recovery_gate()') IS NOT NULL THEN
        CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE
            ON webhook_verifiers FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();
    END IF;
END
$$;
