-- Optional, read-only inventory. Upgrades never depend on this script.
\set ON_ERROR_STOP on
BEGIN READ ONLY;
SELECT f.tenant_id, f.package_name, f.package_release_id, f.id AS flow_id, v.version
FROM flows f JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id
WHERE v.definition::text ~ 'core\.kvStore|\mkv\s*\(' ORDER BY 1,2,4,5;
SELECT tenant_id,id,status FROM runs WHERE status IN ('queued','running','waiting')
    AND (internal_table_access >= 3 OR definition::text ~ 'core\.kvStore|\mkv\s*\(');
SELECT EXISTS (SELECT FROM pg_attribute WHERE attrelid='kv_entries'::regclass
               AND attname='manual' AND NOT attisdropped) AS legacy \gset
\if :legacy
SELECT t.tenant_id,t.key,CASE WHEN l.revision IS NULL THEN 'Promote Test'
    ELSE 'Keep Live, archive Test' END AS decision
FROM kv_entries t LEFT JOIN kv_entries l
    ON l.tenant_id=t.tenant_id AND l.key=t.key AND NOT l.manual
    AND (l.expires_at IS NULL OR l.expires_at>statement_timestamp())
WHERE t.manual AND (t.expires_at IS NULL OR t.expires_at>statement_timestamp())
ORDER BY 1,2;
\else
\echo 'KV Store is already shared.'
SELECT to_regclass('kv_upgrade_conflicts') IS NOT NULL AS archived \gset
\if :archived
SELECT tenant_id,key,revision,expires_at FROM kv_upgrade_conflicts ORDER BY 1,2;
\endif
\endif
COMMIT;
