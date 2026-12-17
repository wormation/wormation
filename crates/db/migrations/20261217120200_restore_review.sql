CREATE TABLE recovery_reviews (
    subject uuid PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    source_id uuid NOT NULL,
    archive_id uuid NOT NULL,
    activated_at timestamptz,
    activated_by uuid
);
CREATE TABLE recovery_dependencies (
    subject uuid NOT NULL REFERENCES recovery_reviews(subject) ON DELETE CASCADE,
    category text NOT NULL,
    body jsonb NOT NULL
);
CREATE INDEX recovery_dependency_subject ON recovery_dependencies(subject);
CREATE TABLE recovery_reseal (
    subject uuid NOT NULL REFERENCES recovery_reviews(subject) ON DELETE CASCADE,
    category text NOT NULL CHECK (category IN ('credentials','oauth_apps','secret_managers')),
    old_id uuid NOT NULL,
    new_id uuid NOT NULL,
    key_id text NOT NULL,
    failed boolean NOT NULL DEFAULT false,
    PRIMARY KEY (subject,category,new_id)
);

CREATE FUNCTION reject_inactive_execution() RETURNS trigger
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    IF EXISTS (SELECT FROM recovery_reviews WHERE subject=NEW.tenant_id AND activated_at IS NULL) THEN
        RAISE EXCEPTION 'restored tenant requires activation review' USING ERRCODE='55P03';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER inactive_runs BEFORE INSERT OR UPDATE OF status ON runs
    FOR EACH ROW WHEN (NEW.status IN ('queued','running','waiting')) EXECUTE FUNCTION reject_inactive_execution();
CREATE TRIGGER inactive_triggers BEFORE INSERT OR UPDATE ON trigger_registrations
    FOR EACH ROW EXECUTE FUNCTION reject_inactive_execution();
DO $$
DECLARE rel text;
BEGIN
    FOREACH rel IN ARRAY ARRAY['credential_jobs','git_sync_jobs','assistant_jobs','plugin_fetches','graphql_schema_jobs']
    LOOP
        EXECUTE format('CREATE TRIGGER inactive_execution BEFORE INSERT ON %I
            FOR EACH ROW EXECUTE FUNCTION reject_inactive_execution()',rel);
    END LOOP;
END;
$$;
