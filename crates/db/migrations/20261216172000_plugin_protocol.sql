-- Installing the migration does not switch the cluster to the new protocol.
CREATE TABLE plugin_protocol_epoch (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    activated_at timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION guard_plugin_protocol() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.plugin_protocol', true) IS DISTINCT FROM '0.3.0' THEN
        RAISE EXCEPTION 'incompatible plugin protocol; upgrade the Wormation replica';
    END IF;
    RETURN NEW;
END $$;

CREATE FUNCTION activate_plugin_protocol_v3() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    LOCK TABLE plugin_protocol_epoch IN ACCESS EXCLUSIVE MODE;
    IF EXISTS (SELECT FROM plugin_protocol_epoch) THEN RETURN; END IF;
    IF NOT EXISTS (SELECT FROM node_behavior_epoch) THEN
        RAISE EXCEPTION 'activate node behavior versions before plugin protocol 0.3.0';
    END IF;
    LOCK TABLE runs, worker_registrations IN ACCESS EXCLUSIVE MODE NOWAIT;
    IF EXISTS (SELECT FROM worker_registrations WHERE NOT stopped AND last_seen_at > now() - interval '2 minutes')
       OR EXISTS (SELECT FROM runs WHERE status = 'running') THEN
        RAISE EXCEPTION 'drain workers and running executions first';
    END IF;
    -- Both dispatch_next_run and broker claims update runs.status. The
    -- registration fence also catches an incompatible worker on restart.
    CREATE TRIGGER plugin_protocol BEFORE UPDATE OF status ON runs
        FOR EACH ROW WHEN (NEW.status = 'running') EXECUTE FUNCTION guard_plugin_protocol();
    CREATE TRIGGER plugin_protocol BEFORE INSERT OR UPDATE ON worker_registrations
        FOR EACH ROW EXECUTE FUNCTION guard_plugin_protocol();
    INSERT INTO plugin_protocol_epoch DEFAULT VALUES;
END $$;
REVOKE ALL ON FUNCTION activate_plugin_protocol_v3() FROM PUBLIC;
