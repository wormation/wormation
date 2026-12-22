ALTER TABLE runs
    ADD COLUMN agent_preview jsonb,
    ADD COLUMN preview_claim integer,
    ADD COLUMN preview_pending jsonb,
    ADD COLUMN preview_decision jsonb,
    ADD COLUMN preview_wait_ms bigint DEFAULT 0,
    -- Older claim statements cannot opt in, including after a worker downgrade.
    ADD CONSTRAINT preview_worker_required CHECK (agent_preview IS NULL OR
        (mode='manual' AND stop_node IS NOT NULL AND
         (status <> 'running' OR preview_claim IS NOT DISTINCT FROM attempts)));

ALTER TABLE ai_memory ADD COLUMN preview_id uuid, ADD COLUMN preview_actor uuid,
    ADD COLUMN preview_expires_at timestamptz;
CREATE INDEX ai_preview_expiry ON ai_memory(preview_expires_at) WHERE preview_id IS NOT NULL;
CREATE INDEX ai_preview_history ON ai_memory(tenant_id,preview_actor,preview_id,flow_id,node_id,id DESC)
    WHERE preview_id IS NOT NULL;
