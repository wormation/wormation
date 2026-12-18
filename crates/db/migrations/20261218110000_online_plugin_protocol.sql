-- Keep the offline activation functions strict. Only this coordinated path
-- accepts live workers. The caller holds the pause lock through commit.
CREATE FUNCTION activate_paused_plugin_protocol_v3() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    LOCK TABLE workflow_dispatch_control IN SHARE MODE NOWAIT;
    IF NOT EXISTS (SELECT FROM workflow_dispatch_control WHERE paused) THEN
        RAISE EXCEPTION 'global pause required';
    END IF;
    LOCK TABLE node_behavior_epoch, plugin_protocol_epoch IN ACCESS EXCLUSIVE MODE;
    IF EXISTS (SELECT FROM plugin_protocol_epoch) THEN RETURN; END IF;

    -- Serialize with worker registration, heartbeat, all claim paths and
    -- definition writes. Do not wait behind long-lived workflow transactions.
    LOCK TABLE flows, flow_versions, flow_package_releases, runs, worker_registrations
        IN ACCESS EXCLUSIVE MODE NOWAIT;
    IF EXISTS (SELECT FROM runs WHERE status = 'running') THEN
        RAISE EXCEPTION 'running executions remain';
    END IF;
    IF EXISTS (
        SELECT FROM worker_registrations CROSS JOIN workflow_dispatch_control
        WHERE NOT stopped AND last_seen_at >= now() - interval '2 minutes'
          AND (NOT pause_supported OR outstanding_claims <> 0
               OR last_seen_at < greatest(changed_at, pause_changed_at, now() - interval '30 seconds')
               OR ('host:plugin-protocol:0.3.0' = ANY(node_capabilities)) IS NOT TRUE)
    ) THEN
        RAISE EXCEPTION 'worker readiness check failed';
    END IF;

    -- Install the same one-way fences as the offline cutover. Workers
    -- continue heartbeating and retain their identities and individual pauses.
    IF NOT EXISTS (SELECT FROM node_behavior_epoch) THEN
        DROP TRIGGER legacy_definition ON flows;
        DROP TRIGGER legacy_definition ON flow_versions;
        DROP TRIGGER legacy_definition ON runs;
        CREATE TRIGGER behavior_epoch BEFORE INSERT OR UPDATE OR DELETE ON flows
            FOR EACH ROW EXECUTE FUNCTION guard_behavior_epoch();
        CREATE TRIGGER behavior_epoch BEFORE INSERT OR UPDATE OR DELETE ON flow_versions
            FOR EACH ROW EXECUTE FUNCTION guard_behavior_epoch();
        CREATE TRIGGER behavior_epoch BEFORE INSERT OR UPDATE OR DELETE ON flow_package_releases
            FOR EACH ROW EXECUTE FUNCTION guard_behavior_epoch();
        CREATE TRIGGER behavior_epoch BEFORE INSERT OR UPDATE OF status, definition OR DELETE ON runs
            FOR EACH ROW EXECUTE FUNCTION guard_behavior_epoch();
        CREATE TRIGGER behavior_epoch BEFORE INSERT OR UPDATE ON worker_registrations
            FOR EACH ROW EXECUTE FUNCTION guard_behavior_epoch();
        INSERT INTO node_behavior_epoch DEFAULT VALUES;
    END IF;
    CREATE TRIGGER plugin_protocol BEFORE UPDATE OF status ON runs
        FOR EACH ROW WHEN (NEW.status = 'running') EXECUTE FUNCTION guard_plugin_protocol();
    CREATE TRIGGER plugin_protocol BEFORE INSERT OR UPDATE ON worker_registrations
        FOR EACH ROW EXECUTE FUNCTION guard_plugin_protocol();
    INSERT INTO plugin_protocol_epoch DEFAULT VALUES;
END $$;
REVOKE ALL ON FUNCTION activate_paused_plugin_protocol_v3() FROM PUBLIC;
