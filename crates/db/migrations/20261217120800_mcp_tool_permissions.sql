-- Outstanding codes issued before tool consent must be authorized again.
ALTER TABLE mcp_oauth_codes ADD COLUMN tools text[];
ALTER TABLE api_tokens ADD COLUMN mcp_client_id uuid,
    ADD COLUMN mcp_tools text[],
    ADD CONSTRAINT mcp_policy_complete CHECK (
      (mcp_client_id IS NULL AND mcp_tools IS NULL) OR
      (resource IS NOT NULL AND mcp_client_id IS NOT NULL AND mcp_tools IS NOT NULL)
    );

CREATE TABLE mcp_tool_preferences (
    tenant_id uuid NOT NULL,
    user_id uuid NOT NULL,
    client_id uuid NOT NULL REFERENCES mcp_oauth_clients(id) ON DELETE CASCADE,
    tools text[] NOT NULL,
    PRIMARY KEY (tenant_id, user_id, client_id),
    FOREIGN KEY (tenant_id, user_id) REFERENCES memberships(tenant_id, user_id) ON DELETE CASCADE
);
