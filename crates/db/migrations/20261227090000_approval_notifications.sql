-- Membership settings and the cross-replica delivery queue are ephemeral
-- installation state. Do not copy subscriptions or pending sends on restore.
CREATE TABLE notification_destinations (
    tenant_id uuid NOT NULL,
    user_id uuid NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    device_id uuid, -- NULL is the account mailbox
    subscription bytea,
    reminder boolean NOT NULL DEFAULT false,
    failed boolean NOT NULL DEFAULT false,
    tested_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id,user_id) REFERENCES memberships ON DELETE CASCADE,
    UNIQUE NULLS NOT DISTINCT (tenant_id,user_id,device_id),
    CHECK ((device_id IS NULL) = (subscription IS NULL))
);

CREATE TABLE notification_codes (
    tenant_id uuid NOT NULL,
    user_id uuid NOT NULL,
    sent_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    digest bytea,
    attempts integer NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id,user_id),
    FOREIGN KEY (tenant_id,user_id) REFERENCES memberships ON DELETE CASCADE
);

-- Consent must not revive after a demotion or an address change.
CREATE FUNCTION revoke_notification_access() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'users' THEN
        DELETE FROM notification_destinations WHERE user_id = OLD.id AND device_id IS NULL;
        DELETE FROM notification_codes WHERE user_id = OLD.id;
    ELSE
        DELETE FROM notification_destinations WHERE tenant_id = OLD.tenant_id AND user_id = OLD.user_id;
        DELETE FROM notification_codes WHERE tenant_id = OLD.tenant_id AND user_id = OLD.user_id;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER notification_email_changed AFTER UPDATE OF email ON users
    FOR EACH ROW WHEN (OLD.email IS DISTINCT FROM NEW.email) EXECUTE FUNCTION revoke_notification_access();
CREATE TRIGGER notification_role_lost AFTER UPDATE OF role ON memberships
    FOR EACH ROW WHEN (NEW.role = 'viewer') EXECUTE FUNCTION revoke_notification_access();

CREATE TABLE notification_deliveries (
    tenant_id uuid NOT NULL,
    approval_id uuid NOT NULL,
    destination_id uuid NOT NULL,
    reminder boolean NOT NULL,
    due_at timestamptz NOT NULL,
    lease uuid,
    attempts integer NOT NULL DEFAULT 0,
    outcome text CHECK (outcome IN ('accepted','failed','skipped')),
    finished_at timestamptz,
    PRIMARY KEY (tenant_id,approval_id,destination_id,reminder),
    FOREIGN KEY (tenant_id,approval_id) REFERENCES run_approvals ON DELETE CASCADE,
    FOREIGN KEY (tenant_id,destination_id) REFERENCES notification_destinations ON DELETE CASCADE
);
CREATE INDEX notification_due ON notification_deliveries(due_at) WHERE outcome IS NULL;
CREATE INDEX notification_destination ON notification_deliveries(tenant_id,destination_id);
CREATE INDEX notification_inbox ON run_approvals(tenant_id,approver_id,created_at DESC,id DESC)
    WHERE status='pending';

-- Fixed one-minute buckets; NULL user is the tenant limit.
CREATE TABLE notification_rates (
    tenant_id uuid NOT NULL REFERENCES tenants ON DELETE CASCADE,
    user_id uuid,
    bucket timestamptz NOT NULL,
    used integer NOT NULL,
    UNIQUE NULLS NOT DISTINCT (tenant_id,user_id),
    FOREIGN KEY (tenant_id,user_id) REFERENCES memberships ON DELETE CASCADE
);
