-- Plan 313: protocol 0.3.0 development links run within a reviewed policy.
-- Every publish rotates the link revision. Runs record the revision and
-- digest of each referenced 0.3 link at admission, never component bytes.
ALTER TABLE plugin_dev_links
    ADD COLUMN revision uuid NOT NULL DEFAULT gen_random_uuid(),
    -- Canonical access and execution policy approved by an administrator.
    -- NULL for protocol 0.2 links, which keep their original permissions.
    ADD COLUMN approved_policy jsonb,
    ADD COLUMN approved_by uuid,
    -- A rebuild that changes the reviewed policy waits here. The last
    -- approved build stays active until the change is confirmed.
    ADD COLUMN pending_digest bytea CHECK (pending_digest IS NULL OR octet_length(pending_digest)=32),
    ADD COLUMN pending_policy jsonb,
    ADD COLUMN pending_changes text[] NOT NULL DEFAULT '{}',
    ADD COLUMN pending_token text,
    ADD COLUMN pending_declined boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT plugin_dev_links_reviewed_protocol
        CHECK (manifest->>'protocol' IS NULL OR approved_policy IS NOT NULL);

-- Columns may only be appended to a replaced view.
CREATE OR REPLACE VIEW enabled_dev_plugins AS
SELECT d.tenant_id, d.package, d.installation, d.root, d.path, d.component_path, d.manifest,
       d.digest, d.component, d.kinds, d.approved_hosts, d.extra_hosts, d.credential_recipes,
       d.approved_types, d.allow_credential, d.icons, d.last_checked_at, d.last_built_at,
       d.last_error, d.failed_digest, d.created_by,
       coalesce((d.manifest->>'hosts_from_credentials')::boolean,false) hosts_from_credentials,
       d.revision, d.approved_policy
FROM plugin_dev_links d JOIN plugin_dev_settings s ON s.enabled;

-- Trusted admission metadata. Every insert path into runs passes this
-- trigger, so callers cannot choose or omit the bound builds.
ALTER TABLE runs ADD COLUMN dev_builds jsonb;

CREATE FUNCTION bind_dev_builds() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.dev_builds := NULL;
    IF jsonb_path_exists(NEW.definition, '$.nodes[*].type ? (@ starts with "devlink.")') THEN
        NEW.dev_builds := (
            SELECT jsonb_object_agg(d.installation::text, jsonb_build_object(
                'package', d.package, 'revision', d.revision, 'digest', encode(d.digest, 'hex')))
            FROM enabled_dev_plugins d
            WHERE d.tenant_id = NEW.tenant_id AND d.approved_policy IS NOT NULL
              AND d.kinds && ARRAY(SELECT jsonb_path_query(NEW.definition, '$.nodes[*].type') #>> '{}'));
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER dev_builds BEFORE INSERT ON runs
    FOR EACH ROW EXECUTE FUNCTION bind_dev_builds();

CREATE FUNCTION keep_dev_builds() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'run development build bindings are immutable';
END $$;
CREATE TRIGGER dev_builds_immutable BEFORE UPDATE OF dev_builds ON runs
    FOR EACH ROW WHEN (NEW.dev_builds IS DISTINCT FROM OLD.dev_builds)
    EXECUTE FUNCTION keep_dev_builds();

-- Older workers understand installed 0.3 guests but not development build
-- authorization. Both dispatch_next_run and broker claims update status,
-- so this fence keeps such workers from claiming bound runs.
CREATE FUNCTION guard_dev_build_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.plugin_dev_builds', true) IS DISTINCT FROM '1' THEN
        RAISE EXCEPTION 'development build runs require an upgraded Wormation worker';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER dev_build_claim BEFORE UPDATE OF status ON runs
    FOR EACH ROW WHEN (NEW.status = 'running' AND NEW.dev_builds IS NOT NULL)
    EXECUTE FUNCTION guard_dev_build_claim();
