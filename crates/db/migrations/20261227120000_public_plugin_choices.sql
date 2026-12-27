-- The public branch never resolves a credential. Both branches are rechecked
-- on dispatch, completion and delivery, including the current host grant.
ALTER TABLE credential_jobs DROP CONSTRAINT credential_jobs_credential_id_check,
  ADD CONSTRAINT credential_jobs_credential_id_check CHECK (
    credential_id IS NOT NULL OR kind='draft_test' OR
    (kind='plugin_choices' AND credential_version IS NULL AND
     choice_operation IS NOT NULL AND starts_with(choice_operation,'choices:'))
  );

ALTER VIEW authorized_plugin_choices RENAME TO credential_plugin_choices;
CREATE VIEW authorized_plugin_choices AS
SELECT * FROM credential_plugin_choices
 WHERE NOT coalesce(declaration ? 'publicHost',false)
UNION ALL
SELECT j.tenant_id,j.id,j.status,j.attempts,j.error,j.choice_result,j.choice_user,
       j.choice_token,j.choice_installation,j.choice_operation,j.choice_parents,
       j.choice_search,j.choice_page,j.choice_cursor,v.dev,NULL::text,r.declaration
  FROM credential_jobs j
  JOIN memberships m ON m.tenant_id=j.tenant_id AND m.user_id=j.choice_user
  JOIN flows f ON f.tenant_id=j.tenant_id AND f.id=j.choice_flow
  JOIN plugin_access v ON v.tenant_id=j.tenant_id AND v.installation=j.choice_installation
  CROSS JOIN LATERAL (
    SELECT v.lookups->j.choice_kind->'routes'->split_part(j.choice_operation,':',2) AS declaration
  ) r
 WHERE j.kind='plugin_choices' AND j.expires_at>now() AND f.archived_at IS NULL
   AND j.credential_id IS NULL AND j.credential_version IS NULL
   AND m.role IN ('owner','admin','editor')
   AND (j.choice_token IS NULL OR EXISTS (
       SELECT FROM api_tokens t WHERE t.tenant_id=j.tenant_id AND t.id=j.choice_token
       AND t.user_id=j.choice_user AND (t.expires_at IS NULL OR t.expires_at>now())
       AND t.scopes @> ARRAY['flows:write','credentials:read']
       AND (t.mcp_tools IS NULL OR 'lookup_plugin_choices'=ANY(t.mcp_tools))))
   AND v.digest=j.choice_digest AND v.revision IS NOT DISTINCT FROM j.choice_revision
   AND j.choice_kind=ANY(v.kinds)
   AND starts_with(j.choice_operation,'choices:')
   AND (v.operation_grants->j.choice_kind) ? j.choice_operation
   AND (v.operation_requests->j.choice_kind) ? j.choice_operation
   AND r.declaration->>'publicHost'=ANY(v.approved_hosts);
