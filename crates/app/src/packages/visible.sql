WITH releases AS (
    SELECT id, name, version, summary, deprecated, major, minor, patch,
           row_number() OVER (PARTITION BY name ORDER BY major DESC, minor DESC, patch DESC) newest,
           row_number() OVER (PARTITION BY name ORDER BY deprecated, major DESC, minor DESC, patch DESC) featured
    FROM flow_package_releases
    WHERE tenant_id=$1 AND NOT is_test AND NOT removed AND deployment_of IS NULL
      AND ($4='' OR name=$4)
), graphs AS (
    SELECT definition FROM flows
    WHERE tenant_id=$1 AND package_release_id IS NULL AND archive_id IS NULL
    UNION ALL
    SELECT v.definition FROM flows f JOIN flow_versions v
      ON v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=f.published_version
    WHERE f.tenant_id=$1 AND f.package_release_id IS NULL AND f.archive_id IS NULL
    UNION ALL
    SELECT definition FROM runs WHERE tenant_id=$1 AND status IN ('queued','running','waiting')
), pins AS (
    SELECT jsonb_path_query(definition, '$.nodes[*] ? (@.type == "core.callPackageEntry").config.target.release') AS pin
    FROM graphs
    UNION
    SELECT jsonb_array_elements(summary->'dependencies') FROM flow_package_releases
    WHERE tenant_id=$1 AND NOT is_test AND NOT removed AND deployment_of IS NULL
), executing AS (
    SELECT f.package_release_id AS snapshot FROM runs x JOIN flows f
      ON f.tenant_id=x.tenant_id AND f.id=x.flow_id
    WHERE x.tenant_id=$1 AND x.status IN ('queued','running','waiting') AND f.package_release_id IS NOT NULL
    UNION
    SELECT c.package_release_id FROM subflow_calls c JOIN runs x
      ON x.tenant_id=c.tenant_id AND x.id=c.parent_run_id
    WHERE c.tenant_id=$1 AND x.status IN ('queued','running','waiting') AND c.package_release_id IS NOT NULL
), usage AS (
    SELECT r.*, (newest=1 OR featured=1 OR version=$5
        OR summary->'release' IN (SELECT pin FROM pins)
        -- An incomplete pin cannot prove that the selected version is unused.
        OR (name,version) IN (SELECT pin->>'package',pin->>'version' FROM pins
                              WHERE nullif(pin->>'digest','') IS NULL)
        OR name IN (SELECT pin->>'package' FROM pins WHERE nullif(pin->>'version','') IS NULL)
        OR id IN (SELECT coalesce(d.deployment_of,d.id) FROM executing
                  JOIN flow_package_releases d ON d.tenant_id=$1 AND d.id=snapshot)
    ) AS visible
    FROM releases r WHERE $2='' OR strpos(lower(name),lower($2))>0 OR strpos(lower(summary->>'title'),lower($2))>0
)
SELECT summary, coalesce(deprecated,false), hidden
FROM (SELECT count(*) AS hidden FROM usage WHERE NOT visible) counts
LEFT JOIN (SELECT * FROM usage WHERE visible
           ORDER BY name, major DESC, minor DESC, patch DESC LIMIT 51 OFFSET $3) page ON true
ORDER BY name, major DESC, minor DESC, patch DESC
