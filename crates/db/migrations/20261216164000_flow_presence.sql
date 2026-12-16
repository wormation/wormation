LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
CREATE TABLE flow_presence (
    tenant_id uuid NOT NULL,
    flow_id uuid NOT NULL,
    stream_id uuid NOT NULL,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, flow_id, stream_id),
    FOREIGN KEY (tenant_id, flow_id) REFERENCES flows(tenant_id, id) ON DELETE CASCADE
) PARTITION BY LIST (tenant_id);
CREATE INDEX flow_presence_active ON flow_presence(tenant_id, flow_id, expires_at, user_id);
CREATE INDEX flow_presence_expiry ON flow_presence(expires_at);

DO $$
DECLARE
    app_schema name := current_schema();
    p record;
BEGIN
    FOR p IN SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound,c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE i.inhparent=format('%I.flows',app_schema)::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.flow_presence PARTITION OF %I.flow_presence %s',
            p.tenant_schema,app_schema,p.bounds);
    END LOOP;
END $$;

CREATE FUNCTION notify_flow_watch() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    key uuid;
BEGIN
    IF TG_ARGV[0] = 'flow' THEN
        key := OLD.id;
    ELSE
        key := coalesce(NEW.flow_id, OLD.flow_id);
    END IF;
    PERFORM pg_notify('flow_watch', coalesce(NEW.tenant_id, OLD.tenant_id)::text || ':' || key::text);
    RETURN NULL;
END $$;
CREATE TRIGGER flow_watch_change AFTER UPDATE OF draft_version, published_version, enabled, archived_at, package_name, package_release_id
    OR DELETE ON flows FOR EACH ROW EXECUTE FUNCTION notify_flow_watch('flow');
CREATE TRIGGER flow_watch_viewers AFTER INSERT OR DELETE ON flow_presence
    FOR EACH ROW EXECUTE FUNCTION notify_flow_watch('viewer');
