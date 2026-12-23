ALTER TABLE trigger_registrations
    DROP CONSTRAINT trigger_registrations_kind_check,
    ADD CONSTRAINT trigger_registrations_kind_check
        CHECK (kind IN ('webhook', 'cron', 'poll', 'github_issues', 'strava_activity', 'stream')),
    ADD COLUMN stream_owner uuid,
    -- Increases with every claim, so that a former holder can no longer commit.
    ADD COLUMN stream_epoch bigint NOT NULL DEFAULT 0,
    ADD COLUMN stream_lease_until timestamptz,
    ADD COLUMN stream_health jsonb NOT NULL DEFAULT '{}'::jsonb;

CREATE INDEX trigger_stream_lease_idx ON trigger_registrations (stream_lease_until)
    WHERE kind = 'stream';
