LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

ALTER TABLE trigger_registrations
    DROP CONSTRAINT trigger_registrations_kind_check,
    ADD CONSTRAINT trigger_registrations_kind_check
        CHECK (kind IN ('webhook', 'cron', 'poll', 'github_issues', 'strava_activity', 'stream', 'callback')),
    DROP CONSTRAINT trigger_registrations_delivery_outcome_check,
    ADD CONSTRAINT trigger_registrations_delivery_outcome_check
        CHECK (delivery_outcome IN ('enqueued', 'duplicate', 'ignored', 'denied'));

CREATE INDEX trigger_callback_route_idx ON trigger_registrations (tenant_id, key)
    WHERE kind = 'callback';

-- Declarations by installed node type, read from the verified component. Null
-- for packages without callback triggers.
ALTER TABLE plugin_versions ADD COLUMN callback_triggers jsonb
    CHECK (jsonb_typeof(callback_triggers) = 'object');

CREATE TABLE callback_accounts (
    tenant_id uuid NOT NULL,
    package text NOT NULL,
    kind text NOT NULL,
    app text NOT NULL,
    account text NOT NULL,
    linked_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (tenant_id, package, kind, app, account)
) PARTITION BY LIST (tenant_id);

DO $$
DECLARE
    app_schema name := current_schema();
    partition record;
BEGIN
    FOR partition IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE i.inhparent = format('%I.flows', app_schema)::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.callback_accounts PARTITION OF %I.callback_accounts %s',
            partition.tenant_schema, app_schema, partition.bounds);
    END LOOP;
END
$$;

-- Keep linked_at: a delayed deauthorization must not remove a newer link.
INSERT INTO callback_accounts (tenant_id, package, kind, app, account, linked_at)
SELECT tenant_id, 'strava', 'strava.activity', application_id::text, athlete_id::text, linked_at
FROM strava_athletes;

-- Servers from before this migration fail Strava callbacks with 503, so Strava
-- retries them instead of losing a deauthorization in a stale table.
DROP TABLE strava_athletes;
