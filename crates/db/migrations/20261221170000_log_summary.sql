-- Shares the output's lifetime. Keep size_bytes specific to the items:
-- sub-flow and expression limits use it to measure downstream inputs.
ALTER TABLE node_run_outputs ADD COLUMN log_summary jsonb;

CREATE OR REPLACE FUNCTION snapshot_size(r runs) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT octet_length(r.definition::text)::bigint + coalesce(octet_length(r.input::text),0)
        + coalesce(octet_length(r.response::text),0) + coalesce(octet_length(r.settings::text),0)
        + coalesce(octet_length(r.variables::text),0) + coalesce(octet_length(r.error),0)
        + coalesce((SELECT sum(octet_length(items::text)::bigint+coalesce(octet_length(lineage::text),0)
            +coalesce(octet_length(log_summary::text),0))
            FROM node_run_outputs WHERE tenant_id=r.tenant_id AND run_id=r.id),0)
        + coalesce((SELECT sum(octet_length(row_to_json(n)::text)) FROM node_runs n
            WHERE tenant_id=r.tenant_id AND run_id=r.id),0)
        + coalesce((SELECT sum(octet_length(row_to_json(t)::text)) FROM run_trace_segments t
            WHERE tenant_id=r.tenant_id AND run_id=r.id),0)
        + coalesce((SELECT sum(size) FROM binary_objects WHERE tenant_id=r.tenant_id AND run_id=r.id),0)
        + coalesce((SELECT sum(octet_length(step::text)) FROM agent_steps WHERE tenant_id=r.tenant_id AND run_id=r.id),0)
        + coalesce((SELECT sum(octet_length(prompt::text)) FROM run_approvals WHERE tenant_id=r.tenant_id AND run_id=r.id),0)
        + coalesce((SELECT sum(octet_length(output::text)) FROM subflow_calls WHERE tenant_id=r.tenant_id AND parent_run_id=r.id),0)
$$;
