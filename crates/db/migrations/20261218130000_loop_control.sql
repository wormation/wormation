-- The child completion trigger updates this ledger before output retention.
ALTER TABLE subflow_calls
    ADD COLUMN loop_source text,
    ADD COLUMN loop_port text,
    ADD COLUMN loop_control jsonb,
    ADD COLUMN loop_rows integer,
    ADD COLUMN loop_hash bytea,
    ADD COLUMN loop_offset bigint,
    ADD COLUMN loop_bytes bigint;

CREATE UNIQUE INDEX loop_token_once ON subflow_calls
    (tenant_id, parent_run_id, node_id, attempt, loop_hash) WHERE loop_hash IS NOT NULL;

CREATE FUNCTION capture_loop_control() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT NEW.wait THEN
        NEW.loop_control := NULL;
    ELSIF OLD.status IS NULL AND NEW.status = 'succeeded' THEN
        SELECT items -> 0 INTO NEW.loop_control FROM node_run_outputs
         WHERE tenant_id = NEW.tenant_id AND run_id = NEW.child_run_id
           AND node_id = NEW.loop_source AND port = NEW.loop_port
           AND item_count = 1 AND size_bytes <= NEW.loop_bytes;
        SELECT item_count INTO NEW.loop_rows FROM node_run_outputs
         WHERE tenant_id = NEW.tenant_id AND run_id = NEW.child_run_id
           AND node_id = NEW.loop_source AND port = 'main';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER capture_loop_control BEFORE UPDATE OF status, wait ON subflow_calls
FOR EACH ROW WHEN (NEW.loop_source IS NOT NULL) EXECUTE FUNCTION capture_loop_control();
