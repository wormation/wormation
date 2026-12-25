-- Workers predating the edit policy only claim 'queued'. Versioned tests
-- use a separate queue state and run once (including after a worker crash).
ALTER TABLE credential_jobs
    DROP CONSTRAINT credential_jobs_status_check,
    ADD CONSTRAINT credential_jobs_status_check CHECK (status IN
        ('awaiting_callback','queued','edit_queued','running','succeeded','failed')),
    ADD COLUMN edit_snapshot boolean NOT NULL DEFAULT false,
    ADD COLUMN discovered_target jsonb;

CREATE INDEX credential_jobs_edit_queue_idx ON credential_jobs (created_at)
    WHERE status = 'edit_queued';

-- Unversioned edits and pending grants cannot be reconciled with a new target.
UPDATE credential_jobs SET status='failed', state_hash=NULL, sealed_payload='{}',
    draft_meta=NULL, finished_at=now(), error='Credential service upgraded; retry the operation'
WHERE credential_id IS NOT NULL AND kind IN ('draft_test','oauth_exchange')
  AND status IN ('queued','running','awaiting_callback');
