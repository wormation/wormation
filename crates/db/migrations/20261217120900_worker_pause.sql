CREATE TABLE workflow_dispatch_control (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    paused boolean NOT NULL DEFAULT false,
    changed_at timestamptz NOT NULL DEFAULT '-infinity'
);
INSERT INTO workflow_dispatch_control DEFAULT VALUES;

ALTER TABLE worker_registrations
    ADD COLUMN pause_supported boolean NOT NULL DEFAULT false,
    ADD COLUMN individually_paused boolean NOT NULL DEFAULT false,
    ADD COLUMN outstanding_claims integer NOT NULL DEFAULT 0,
    ADD COLUMN pause_changed_at timestamptz NOT NULL DEFAULT '-infinity';

-- The singleton has its own table. Use a shared relation lock so concurrent
-- claimers do not continually rewrite the same tuple's MultiXact header.
-- Setters take EXCLUSIVE before reading any state. The volatile function
-- reads a fresh snapshot after waiting for that lock.
CREATE FUNCTION lock_workflow_worker(instance uuid) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE
    label text;
BEGIN
    LOCK TABLE workflow_dispatch_control IN SHARE MODE;
    PERFORM 1 FROM workflow_dispatch_control WHERE NOT paused;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT worker_id INTO label FROM worker_registrations
      WHERE instance_id = instance AND pause_supported AND NOT stopped
        AND NOT individually_paused FOR SHARE;
    RETURN label;
END
$$;
