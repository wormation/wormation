-- Plan 371: installed versions and development links share one access view.
-- The policy of the active link build is its grant. Callers that need the
-- exact link revision check it separately.
CREATE VIEW plugin_access AS
SELECT tenant_id,installation,digest,kinds,approved_hosts,allow_credential,approved_types,
       operation_requests,operation_grants,false dev
  FROM plugin_versions WHERE enabled
UNION ALL
SELECT d.tenant_id,d.installation,d.digest,d.kinds,d.approved_hosts,d.allow_credential,d.approved_types,
       o.operations,o.operations,true
  FROM enabled_dev_plugins d
  CROSS JOIN LATERAL (
    SELECT coalesce(jsonb_object_agg('devlink.' || d.package || '.' || k.key,k.value->'requires'),'{}') operations
      FROM jsonb_each(d.approved_policy->'kinds') k) o;

CREATE OR REPLACE VIEW authorized_plugin_choices AS
SELECT j.tenant_id,j.id,j.status,j.attempts,j.error,j.choice_result,j.choice_user,
       j.choice_token,j.choice_installation,j.choice_operation,j.choice_parents,
       j.choice_search,j.choice_page
  FROM credential_jobs j
  JOIN memberships m ON m.tenant_id=j.tenant_id AND m.user_id=j.choice_user
  JOIN flows f ON f.tenant_id=j.tenant_id AND f.id=j.choice_flow
  JOIN credentials c ON c.tenant_id=j.tenant_id AND c.id=j.credential_id
  JOIN plugin_access v ON v.tenant_id=j.tenant_id AND v.installation=j.choice_installation
 WHERE j.kind='plugin_choices' AND j.expires_at>now() AND f.archived_at IS NULL
   AND m.role IN ('owner','admin','editor')
   AND (j.choice_token IS NULL OR EXISTS (
       SELECT FROM api_tokens t WHERE t.tenant_id=j.tenant_id AND t.id=j.choice_token
       AND t.user_id=j.choice_user AND (t.expires_at IS NULL OR t.expires_at>now())
       AND t.scopes @> ARRAY['flows:write','credentials:read']
       AND (t.mcp_tools IS NULL OR 'lookup_plugin_choices'=ANY(t.mcp_tools))))
   AND v.allow_credential AND v.digest=j.choice_digest
   AND j.choice_kind=ANY(v.kinds)
   AND (v.operation_grants->j.choice_kind) ? j.choice_operation
   AND (v.operation_requests->j.choice_kind) ? j.choice_operation
   AND NOT c.protected_only AND c.updated_at=j.credential_version
   AND c.type=CASE WHEN split_part(j.choice_operation,':',2)='projects'
                   THEN 'httpBearer' ELSE 'forgejoApi' END
   AND split_part(split_part(coalesce(c.public_meta->>'baseUrl',c.public_meta->>'origin'),
                              'https://',2),'/',1)=ANY(v.approved_hosts);

-- Workers that predate this support reject forge, protected and lookup kinds.
CREATE OR REPLACE FUNCTION dev_policy_level(policy jsonb) RETURNS integer LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN jsonb_path_exists(policy, '$.kinds.*.requires[*] ? (@ starts with "protected-"
            || @ starts with "lookup:" || @ == "github-api" || @ == "gitlab-api" || @ == "forgejo-api")') THEN 5
        WHEN policy ? 'provider' OR jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ == "http-alternative")') THEN 4
        WHEN jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ == "approval" || @ == "signed-response")') THEN 3
        WHEN jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ starts with "binary-")') THEN 2
        ELSE 1 END
$$;
