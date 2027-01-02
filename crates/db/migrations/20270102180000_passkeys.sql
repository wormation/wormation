-- Account credentials are shared like users and sessions. Tenant membership
-- and local_login are checked separately at each authorization boundary.
CREATE TABLE passkeys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    rp_id text NOT NULL,
    credential_id bytea NOT NULL CHECK (octet_length(credential_id) BETWEEN 1 AND 1023),
    verifier jsonb NOT NULL,
    revision bigint NOT NULL DEFAULT 0,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    UNIQUE (rp_id, credential_id),
    UNIQUE (user_id, id)
);

ALTER TABLE sessions ADD COLUMN passkey_id uuid,
    ADD FOREIGN KEY (user_id, passkey_id) REFERENCES passkeys(user_id, id) ON DELETE CASCADE,
    ADD CHECK (passkey_id IS NULL OR (password_login AND csrf_hash IS NOT NULL));

CREATE TABLE passkey_attempts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    origin text NOT NULL,
    binding bytea NOT NULL,
    -- Login has no account yet. Registration binds all three fields.
    user_id uuid REFERENCES users(id) ON DELETE CASCADE,
    tenant_id uuid REFERENCES tenants(id) ON DELETE CASCADE,
    name text,
    state jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '5 minutes',
    CHECK (num_nonnulls(user_id, tenant_id, name) IN (0, 3))
);
CREATE INDEX passkey_attempts_expiry ON passkey_attempts(expires_at);
