-- Declarations are extracted once from the verified component. Link revisions
-- also change on manifest-only edits, even when the component digest is stable.
ALTER TABLE plugin_versions ADD COLUMN lookups jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(lookups)='object');
ALTER TABLE plugin_dev_links ADD COLUMN lookups jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(lookups)='object');
ALTER TABLE credential_jobs ADD COLUMN choice_revision uuid,
    ADD COLUMN choice_cursor text, ADD COLUMN choice_next_cursor text;

CREATE OR REPLACE VIEW plugin_access AS
SELECT tenant_id,installation,digest,kinds,approved_hosts,allow_credential,approved_types,
       operation_requests,operation_grants,false dev,lookups,NULL::uuid revision,credential_recipes,
       hosts_from_credentials
  FROM plugin_versions WHERE enabled
UNION ALL
SELECT d.tenant_id,d.installation,d.digest,d.kinds,d.approved_hosts,d.allow_credential,d.approved_types,
       o.operations,o.operations,true,l.lookups,d.revision,d.credential_recipes,d.hosts_from_credentials
  FROM enabled_dev_plugins d
  JOIN plugin_dev_links l USING(tenant_id,installation)
  CROSS JOIN LATERAL (
    SELECT coalesce(jsonb_object_agg('devlink.' || d.package || '.' || k.key,k.value->'requires'),'{}') operations
      FROM jsonb_each(d.approved_policy->'kinds') k) o;

CREATE OR REPLACE VIEW authorized_plugin_choices AS
SELECT j.tenant_id,j.id,j.status,j.attempts,j.error,j.choice_result,j.choice_user,
       j.choice_token,j.choice_installation,j.choice_operation,j.choice_parents,
       j.choice_search,j.choice_page,j.choice_cursor,v.dev,g.recipe,
       v.lookups->j.choice_kind->'routes'->split_part(j.choice_operation,':',2) AS declaration
  FROM credential_jobs j
  JOIN memberships m ON m.tenant_id=j.tenant_id AND m.user_id=j.choice_user
  JOIN flows f ON f.tenant_id=j.tenant_id AND f.id=j.choice_flow
  JOIN credentials c ON c.tenant_id=j.tenant_id AND c.id=j.credential_id
  JOIN plugin_access v ON v.tenant_id=j.tenant_id AND v.installation=j.choice_installation
  LEFT JOIN LATERAL (
    SELECT a.recipe FROM active_plugin_credentials a
     WHERE a.tenant_id=j.tenant_id AND a.id=c.id AND a.installation=v.installation
       AND a.recipe=ANY(v.approved_types)
       AND v.credential_recipes->a.recipe->'definition'->'auth'->>'kind'
           IN ('bearer','basic','header','oauth2_client_credentials')
       AND EXISTS (SELECT FROM jsonb_array_elements(v.credential_recipes->a.recipe->'bindings') b
                    WHERE (b->'kinds') ? (v.lookups->j.choice_kind->>'kind'))
     ORDER BY a.recipe LIMIT 1
  ) g ON true
 WHERE j.kind='plugin_choices' AND j.expires_at>now() AND f.archived_at IS NULL
   AND m.role IN ('owner','admin','editor')
   AND (j.choice_token IS NULL OR EXISTS (
       SELECT FROM api_tokens t WHERE t.tenant_id=j.tenant_id AND t.id=j.choice_token
       AND t.user_id=j.choice_user AND (t.expires_at IS NULL OR t.expires_at>now())
       AND t.scopes @> ARRAY['flows:write','credentials:read']
       AND (t.mcp_tools IS NULL OR 'lookup_plugin_choices'=ANY(t.mcp_tools))))
   AND v.digest=j.choice_digest AND v.revision IS NOT DISTINCT FROM j.choice_revision
   AND j.choice_kind=ANY(v.kinds)
   AND (v.operation_grants->j.choice_kind) ? j.choice_operation
   AND (v.operation_requests->j.choice_kind) ? j.choice_operation
   AND NOT c.protected_only AND c.updated_at=j.credential_version
   AND CASE WHEN starts_with(j.choice_operation,'choices:') THEN
       (v.lookups->j.choice_kind->'routes') ? split_part(j.choice_operation,':',2)
       AND c.provider_installation IS NULL AND (
         (v.allow_credential AND c.type IN ('httpBearer','httpHeader','httpBasic')
          AND c.public_meta->>'origin'=ANY(SELECT 'https://' || h FROM unnest(v.approved_hosts) h))
         OR (starts_with(c.type,'plugin:') AND g.recipe IS NOT NULL))
     ELSE
       v.allow_credential AND starts_with(j.choice_operation,'lookup:')
       AND c.type=CASE WHEN split_part(j.choice_operation,':',2)='projects'
                       THEN 'httpBearer' ELSE 'forgejoApi' END
       AND split_part(split_part(coalesce(c.public_meta->>'baseUrl',c.public_meta->>'origin'),
                                  'https://',2),'/',1)=ANY(v.approved_hosts)
     END;
