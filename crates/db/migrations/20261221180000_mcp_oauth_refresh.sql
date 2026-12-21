-- Only codes issued after the new consent screen can start a renewable grant.
ALTER TABLE mcp_oauth_codes ADD COLUMN refresh_until timestamptz;

-- expires_at remains the bearer lifetime, including for non-OAuth API tokens.
ALTER TABLE api_tokens
    ADD COLUMN mcp_refresh_hash bytea,
    ADD COLUMN mcp_refresh_until timestamptz,
    ADD CONSTRAINT mcp_refresh_complete CHECK (
        (mcp_refresh_hash IS NULL AND mcp_refresh_until IS NULL) OR
        (mcp_refresh_hash IS NOT NULL AND mcp_refresh_until IS NOT NULL
         AND user_id IS NOT NULL AND mcp_client_id IS NOT NULL
         AND expires_at IS NOT NULL AND expires_at <= mcp_refresh_until)
    );
CREATE UNIQUE INDEX api_tokens_mcp_refresh_idx ON api_tokens (mcp_refresh_hash)
    WHERE mcp_refresh_hash IS NOT NULL;

-- Reuse of any consumed refresh token revokes only its own connection.
CREATE TABLE mcp_consumed_refresh_tokens (
    token_hash bytea PRIMARY KEY,
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL REFERENCES api_tokens(id) ON DELETE CASCADE
);
CREATE INDEX mcp_consumed_connection_idx ON mcp_consumed_refresh_tokens (connection_id);
