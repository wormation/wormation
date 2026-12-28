CREATE INDEX subflow_revision_pins ON subflow_calls
    (tenant_id, target_flow_id, flow_version, parent_run_id)
    WHERE flow_version IS NOT NULL;

-- Older workers recorded the version but not the target of a serial batch.
-- Use its child while available. If already expired, conservatively protect
-- matching version numbers in this tenant until the parent finishes.
CREATE VIEW active_revision_pins AS
SELECT c.tenant_id, coalesce(c.target_flow_id, child.flow_id) AS flow_id, c.flow_version AS version
FROM subflow_calls c
JOIN runs r ON r.tenant_id = c.tenant_id AND r.id = c.parent_run_id
LEFT JOIN runs child ON c.target_flow_id IS NULL AND child.tenant_id=c.tenant_id AND child.id=c.child_run_id
WHERE c.flow_version IS NOT NULL AND c.package_release_id IS NULL
  AND r.status IN ('queued', 'running', 'waiting');

-- Find the Nth newest existing row first: version numbers can have gaps.
-- Limit after excluding protected rows, so even a long run of pins cannot
-- prevent the oldest eligible revisions from being collected.
CREATE FUNCTION revision_candidates(
    tenant uuid, flow uuid, keep_count integer, draft bigint, published bigint, batch bigint
) RETURNS TABLE(version bigint) LANGUAGE sql STABLE AS $$
    SELECT v.version FROM flow_versions v
    WHERE v.tenant_id = tenant AND v.flow_id = flow AND keep_count > 0
      AND v.version < (
          SELECT newest.version FROM flow_versions newest
          WHERE newest.tenant_id = tenant AND newest.flow_id = flow
          ORDER BY newest.version DESC OFFSET (keep_count - 1) LIMIT 1
      )
      AND v.version <> draft AND v.version IS DISTINCT FROM published
      AND NOT EXISTS (
          SELECT FROM active_revision_pins pin
          WHERE pin.tenant_id = tenant AND (pin.flow_id = flow OR pin.flow_id IS NULL)
            AND pin.version = v.version
      )
    ORDER BY v.version LIMIT batch
$$;
