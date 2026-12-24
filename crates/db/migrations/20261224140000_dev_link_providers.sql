-- Plan 371: development links may be credential providers or use one.
-- A provider contains no component and exports no nodes.
ALTER TABLE plugin_dev_links DROP CONSTRAINT plugin_dev_links_component_check;
ALTER TABLE plugin_dev_links ADD CONSTRAINT plugin_dev_links_component_check CHECK (
    (cardinality(kinds) = 0 AND octet_length(component) = 0 AND approved_policy IS NOT NULL)
    OR (cardinality(kinds) > 0 AND octet_length(component) BETWEEN 1 AND 25165824));

-- Linked consumers of one provider share its development accounts, so a
-- worker must select the recipe by link. Older workers do not.
CREATE OR REPLACE FUNCTION dev_policy_level(policy jsonb) RETURNS integer LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN policy ? 'provider' OR jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ == "http-alternative")') THEN 4
        WHEN jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ == "approval" || @ == "signed-response")') THEN 3
        WHEN jsonb_path_exists(policy,
            '$.kinds.*.requires[*] ? (@ starts with "binary-")') THEN 2
        ELSE 1 END
$$;
