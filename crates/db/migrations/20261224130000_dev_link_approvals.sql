-- Plan 371: development links may send approval requests and wait for signed
-- responses. Compare the needed level with the one a worker announces.
CREATE OR REPLACE FUNCTION dev_policy_level(policy jsonb) RETURNS integer LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ == "approval" || @ == "signed-response")') THEN 3
        WHEN jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ starts with "binary-")') THEN 2
        ELSE 1 END
$$;

CREATE OR REPLACE FUNCTION guard_dev_build_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.plugin_dev_builds', true) IS DISTINCT FROM '1'
        OR (SELECT max((build->>'level')::integer) FROM jsonb_each(NEW.dev_builds) b(id, build))
            > coalesce(nullif(current_setting('wormation.plugin_dev_level', true), ''), '1')::integer THEN
        RAISE EXCEPTION 'development build runs require an upgraded Wormation worker';
    END IF;
    RETURN NEW;
END $$;
