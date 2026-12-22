-- Older replicas may still write installation_update_state during rollout.
-- Never promote those changelog-only results to published releases.
CREATE TABLE installation_verified_updates (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    source_key TEXT NOT NULL,
    lease_until TIMESTAMPTZ,
    retry_at TIMESTAMPTZ,
    checked_at TIMESTAMPTZ,
    succeeded_at TIMESTAMPTZ,
    last_error TEXT,
    snapshot TEXT,
    snapshot_sha256 TEXT
);
