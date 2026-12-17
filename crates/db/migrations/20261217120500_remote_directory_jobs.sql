-- Short-lived, read-only discovery. Only capable workers claim this queue.
CREATE UNLOGGED TABLE remote_directory_jobs (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    credential_id uuid NOT NULL,
    credential_version timestamptz NOT NULL,
    jump_id uuid,
    jump_version timestamptz,
    path text NOT NULL,
    claimed boolean NOT NULL DEFAULT false,
    result jsonb,
    error text,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp() + interval '30 seconds',
    FOREIGN KEY (tenant_id,credential_id) REFERENCES credentials(tenant_id,id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id,jump_id) REFERENCES credentials(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX remote_directory_pending ON remote_directory_jobs(expires_at) WHERE NOT claimed;
DO $$
BEGIN
    IF to_regprocedure('check_recovery_gate()') IS NOT NULL THEN
        CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE
            ON remote_directory_jobs FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();
    END IF;
END $$;
