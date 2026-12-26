LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE run_approvals
    ADD COLUMN review jsonb,
    ADD COLUMN outcome_key text,
    ADD COLUMN answers jsonb;

-- Replace only the original anonymous actor check, including on upgraded tenants.
DO $$
DECLARE actor_check name;
BEGIN
    SELECT conname INTO STRICT actor_check FROM pg_constraint
     WHERE conrelid='run_approvals'::regclass AND contype='c'
       AND pg_get_constraintdef(oid) LIKE '%decided_by%';
    EXECUTE format('ALTER TABLE run_approvals DROP CONSTRAINT %I', actor_check);
END $$;

ALTER TABLE run_approvals
    ADD CONSTRAINT approval_actor CHECK (
        (status IN ('approved','rejected','custom')) = (decided_by IS NOT NULL)),
    ADD CONSTRAINT approval_response CHECK (
        (status <> 'custom' OR review IS NOT NULL) AND
        CASE WHEN review IS NOT NULL AND decided_by IS NOT NULL THEN
            outcome_key IS NOT NULL AND answers IS NOT NULL AND jsonb_typeof(answers)='object'
            AND CASE WHEN status='custom' THEN outcome_key ~ '^[a-z][a-z0-9_]{0,31}$'
                     AND outcome_key NOT IN ('approved','rejected','timeout','main','error')
                     ELSE outcome_key = status::text END
        ELSE outcome_key IS NULL AND answers IS NULL END);

CREATE INDEX pending_approval_runs ON run_approvals (tenant_id,run_id,expires_at)
    WHERE status='pending';

-- Old sessions must neither overwrite a v2 draft nor claim a v2 snapshot.
-- Check the session first to avoid inspecting large graphs on current replicas.
CREATE FUNCTION guard_approval_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.approval_version', true) IS DISTINCT FROM '2' THEN
        IF NEW.definition @> '{"nodes":[{"type":"core.approval","behaviorVersion":2}]}'
           OR (TG_OP='UPDATE' AND OLD.definition @> '{"nodes":[{"type":"core.approval","behaviorVersion":2}]}') THEN
            RAISE EXCEPTION 'Approval v2 requires an upgraded replica';
        END IF;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER approval_version BEFORE INSERT OR UPDATE OF definition,published_version ON flows
    FOR EACH ROW EXECUTE FUNCTION guard_approval_version();
CREATE TRIGGER approval_version BEFORE INSERT OR UPDATE OF definition ON flow_versions
    FOR EACH ROW EXECUTE FUNCTION guard_approval_version();
CREATE TRIGGER approval_version BEFORE INSERT OR UPDATE OF definition,status ON runs
    FOR EACH ROW EXECUTE FUNCTION guard_approval_version();

ALTER FUNCTION snapshot_size(runs) RENAME TO snapshot_size_without_review;
CREATE FUNCTION snapshot_size(r runs) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT snapshot_size_without_review(r) + coalesce((
        SELECT sum(octet_length(review::text)::bigint + coalesce(octet_length(answers::text),0)
                    + coalesce(octet_length(outcome_key),0))::bigint
          FROM run_approvals WHERE tenant_id=r.tenant_id AND run_id=r.id AND review IS NOT NULL
    ), 0)
$$;
