-- Plan 371: development links may transfer files. Workers that predate this
-- support reject such builds, so they must not claim the runs. Raise the level
-- when links gain further operations.
CREATE FUNCTION dev_policy_level(policy jsonb) RETURNS integer LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN jsonb_path_exists(policy,
        '$.kinds.*.requires[*] ? (@ starts with "binary-")') THEN 2 ELSE 1 END
$$;

CREATE OR REPLACE FUNCTION bind_dev_builds() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.dev_builds := NULL;
    IF jsonb_path_exists(NEW.definition, '$.nodes[*].type ? (@ starts with "devlink.")') THEN
        NEW.dev_builds := (
            SELECT jsonb_object_agg(d.installation::text, jsonb_build_object(
                'package', d.package, 'revision', d.revision, 'digest', encode(d.digest, 'hex'),
                'level', dev_policy_level(d.approved_policy)))
            FROM enabled_dev_plugins d
            WHERE d.tenant_id = NEW.tenant_id AND d.approved_policy IS NOT NULL
              AND d.kinds && ARRAY(SELECT jsonb_path_query(NEW.definition, '$.nodes[*].type') #>> '{}'));
    END IF;
    RETURN NEW;
END $$;

CREATE OR REPLACE FUNCTION guard_dev_build_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.plugin_dev_builds', true) IS DISTINCT FROM '1'
        OR (jsonb_path_exists(NEW.dev_builds, '$.*.level ? (@ > 1)')
            AND coalesce(nullif(current_setting('wormation.plugin_dev_level', true), ''), '1')::integer < 2) THEN
        RAISE EXCEPTION 'development build runs require an upgraded Wormation worker';
    END IF;
    RETURN NEW;
END $$;
