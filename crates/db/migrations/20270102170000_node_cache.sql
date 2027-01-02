LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE node_runs ADD COLUMN cache_summary jsonb;

CREATE TABLE node_cache_scopes (
    tenant_id uuid NOT NULL,
    flow_id uuid NOT NULL,
    node_id text NOT NULL,
    version bigint NOT NULL,
    generation uuid NOT NULL DEFAULT gen_random_uuid(),
    -- Manual runs use the authenticated runner's UUID, never editor input.
    audience text NOT NULL DEFAULT 'live',
    PRIMARY KEY (tenant_id,flow_id,node_id,audience),
    UNIQUE (tenant_id,flow_id,node_id,generation),
    FOREIGN KEY (tenant_id,flow_id) REFERENCES flows(tenant_id,id) ON DELETE CASCADE
) PARTITION BY LIST (tenant_id);
CREATE TABLE node_cache_entries (
    tenant_id uuid NOT NULL,
    flow_id uuid NOT NULL,
    node_id text NOT NULL,
    generation uuid NOT NULL,
    digest bytea NOT NULL CHECK (octet_length(digest)=32),
    -- Preserve the exact JSON encoding and numeric representation on a hit.
    result json NOT NULL CHECK (json_typeof(result)='object'),
    bytes integer NOT NULL CHECK (bytes BETWEEN 2 AND 16384 AND bytes=octet_length(result::text)),
    written_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id,flow_id,node_id,generation,digest),
    FOREIGN KEY (tenant_id,flow_id,node_id,generation)
        REFERENCES node_cache_scopes(tenant_id,flow_id,node_id,generation) ON DELETE CASCADE
) PARTITION BY LIST (tenant_id);
CREATE INDEX node_cache_expiry ON node_cache_entries(expires_at);

DO $$
DECLARE p record;
BEGIN
    FOR p IN SELECT n.nspname AS schema_name, pg_get_expr(c.relpartbound,c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE i.inhparent='flows'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.node_cache_scopes PARTITION OF node_cache_scopes %s',p.schema_name,p.bounds);
        EXECUTE format('CREATE TABLE %I.node_cache_entries PARTITION OF node_cache_entries %s',p.schema_name,p.bounds);
    END LOOP;
END $$;
CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE ON node_cache_scopes
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();
CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE ON node_cache_entries
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();

-- A normal publication promotes the draft. An archive restore may point
-- to a different snapshot, so leave those scopes for first access.
CREATE FUNCTION reset_node_cache() RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    IF TG_OP='UPDATE' THEN
        DELETE FROM node_cache_scopes WHERE tenant_id=NEW.tenant_id AND flow_id=NEW.id;
    END IF;
    IF NEW.archive_id IS NULL AND NEW.published_version=NEW.draft_version
       AND NEW.definition @> '{"nodes":[{"type":"core.cache"}]}'::jsonb THEN
        INSERT INTO node_cache_scopes (tenant_id,flow_id,node_id,version)
        SELECT NEW.tenant_id,NEW.id,n->>'id',NEW.published_version
        FROM jsonb_array_elements(NEW.definition->'nodes') n WHERE n->>'type'='core.cache';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER init_node_cache AFTER INSERT ON flows FOR EACH ROW
    WHEN (NEW.published_version IS NOT NULL) EXECUTE FUNCTION reset_node_cache();
CREATE TRIGGER reset_node_cache AFTER UPDATE OF published_version,archive_id ON flows
    FOR EACH ROW WHEN (OLD.published_version IS DISTINCT FROM NEW.published_version
                        OR OLD.archive_id IS DISTINCT FROM NEW.archive_id)
    EXECUTE FUNCTION reset_node_cache();

CREATE FUNCTION reset_manual_node_cache() RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    DELETE FROM node_cache_scopes WHERE tenant_id=NEW.tenant_id AND flow_id=NEW.id
        AND audience <> 'live';
    RETURN NULL;
END $$;
CREATE TRIGGER reset_manual_node_cache AFTER UPDATE OF draft_version ON flows
    FOR EACH ROW WHEN (OLD.draft_version IS DISTINCT FROM NEW.draft_version)
    EXECUTE FUNCTION reset_manual_node_cache();

-- A grant can change without a new publication. Discard general-purpose
-- results and fence in-flight fills in the same transaction. Anonymous
-- lookups have no dependency on stored credentials or plugins.
CREATE FUNCTION reset_cache_access() RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
DECLARE
    subject_id uuid;
BEGIN
    subject_id := CASE WHEN TG_OP='DELETE' THEN OLD.tenant_id ELSE NEW.tenant_id END;
    DELETE FROM node_cache_scopes s USING flow_versions v
    WHERE s.tenant_id=subject_id AND v.tenant_id=subject_id
      AND v.flow_id=s.flow_id AND v.version=s.version
      AND EXISTS (
          SELECT FROM jsonb_array_elements(v.definition->'nodes') n
          WHERE n->>'id'=s.node_id AND n->>'type'='core.cache'
            AND (n->'config'->>'mode'='preserve' OR
                 (NOT (n->'config' ? 'mode') AND NOT (n->'config' ? 'inputs')))
      );
    RETURN NULL;
END $$;

DO $$
DECLARE relation_name text;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY[
        'credentials','oauth_apps','plugin_versions','plugin_credential_links',
        'tenant_network_allowlist','plugin_http_bindings'
    ] LOOP
        EXECUTE format('CREATE TRIGGER reset_cache_access AFTER UPDATE OR DELETE OR INSERT ON %I
            FOR EACH ROW EXECUTE FUNCTION reset_cache_access()', relation_name);
    END LOOP;
END $$;

-- Both broker and PostgreSQL workers enter running through this transition.
-- Older readers select by version alone and could read another audience.
CREATE FUNCTION guard_cache_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.node_cache',true) IS DISTINCT FROM '2'
       AND NEW.definition @> '{"nodes":[{"type":"core.cache"}]}'::jsonb THEN
        RAISE EXCEPTION 'Cache requires a compatible worker';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER guard_cache_claim BEFORE UPDATE OF status ON runs
    FOR EACH ROW WHEN (NEW.status='running') EXECUTE FUNCTION guard_cache_claim();
