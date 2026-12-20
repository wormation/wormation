ALTER TABLE credential_jobs
    DROP CONSTRAINT credential_jobs_kind_check,
    ADD CONSTRAINT credential_jobs_kind_check CHECK (kind IN
        ('test','draft_test','oauth_exchange','models','database_catalog','mcp_tools','plugin_choices')),
    ADD COLUMN choice_user uuid,
    ADD COLUMN choice_token uuid,
    ADD COLUMN choice_flow uuid,
    ADD COLUMN choice_installation uuid,
    ADD COLUMN choice_digest bytea,
    ADD COLUMN choice_kind text,
    ADD COLUMN choice_operation text,
    ADD COLUMN choice_parents jsonb,
    ADD COLUMN choice_search text,
    ADD COLUMN choice_page integer,
    ADD COLUMN choice_next uuid,
    ADD COLUMN choice_result jsonb CHECK (octet_length(choice_result::text) <= 32768);
CREATE INDEX credential_choice_rate ON credential_jobs(tenant_id,choice_user,created_at)
    WHERE choice_user IS NOT NULL;
CREATE UNIQUE INDEX credential_choice_next ON credential_jobs(tenant_id,choice_next)
    WHERE choice_next IS NOT NULL;

-- A lookup never inherits a run claim. Check the same live authority for
-- admission, dispatch and delivery, even if a credential has since rotated.
CREATE VIEW authorized_plugin_choices AS
SELECT j.tenant_id,j.id,j.status,j.attempts,j.error,j.choice_result,j.choice_user,
       j.choice_token,j.choice_installation,j.choice_operation,j.choice_parents,
       j.choice_search,j.choice_page
  FROM credential_jobs j
  JOIN memberships m ON m.tenant_id=j.tenant_id AND m.user_id=j.choice_user
  JOIN flows f ON f.tenant_id=j.tenant_id AND f.id=j.choice_flow
  JOIN credentials c ON c.tenant_id=j.tenant_id AND c.id=j.credential_id
  JOIN plugin_versions v ON v.tenant_id=j.tenant_id AND v.installation=j.choice_installation
 WHERE j.kind='plugin_choices' AND j.expires_at>now() AND f.archived_at IS NULL
   AND m.role IN ('owner','admin','editor')
   AND (j.choice_token IS NULL OR EXISTS (
       SELECT FROM api_tokens t WHERE t.tenant_id=j.tenant_id AND t.id=j.choice_token
       AND t.user_id=j.choice_user AND (t.expires_at IS NULL OR t.expires_at>now())
       AND t.scopes @> ARRAY['flows:write','credentials:read']
       AND (t.mcp_tools IS NULL OR 'lookup_plugin_choices'=ANY(t.mcp_tools))))
   AND v.enabled AND v.allow_credential AND v.digest=j.choice_digest
   AND j.choice_kind=ANY(v.kinds)
   AND (v.operation_grants->j.choice_kind) ? j.choice_operation
   AND (v.operation_requests->j.choice_kind) ? j.choice_operation
   AND NOT c.protected_only AND c.updated_at=j.credential_version
   AND c.type=CASE WHEN split_part(j.choice_operation,':',2)='projects'
                   THEN 'httpBearer' ELSE 'forgejoApi' END
   AND split_part(split_part(coalesce(c.public_meta->>'baseUrl',c.public_meta->>'origin'),
                              'https://',2),'/',1)=ANY(v.approved_hosts);
