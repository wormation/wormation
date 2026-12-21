-- Existing bindings remain search-only. Each revision advances independently.
ALTER TABLE github_search_settings
    ADD COLUMN release_credential_id uuid,
    ADD COLUMN release_revision bigint NOT NULL DEFAULT 0,
    ADD FOREIGN KEY (tenant_id, release_credential_id)
        REFERENCES credentials(tenant_id,id) DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE plugin_fetches ADD COLUMN release_revision bigint;
UPDATE plugin_fetches SET release_revision=0
    WHERE source_id IS NULL AND instance_id IS NULL
      AND (request ? 'Github' OR request ? 'Preview');

ALTER TABLE github_search_budgets ADD COLUMN core jsonb NOT NULL DEFAULT '{}';
ALTER TABLE github_anonymous_budget ADD COLUMN core jsonb NOT NULL DEFAULT '{}';

-- Only anonymous public GitHub topic results. No credentials or tenant data.
CREATE TABLE github_topic_cache (
    singleton boolean PRIMARY KEY CHECK (singleton),
    pages jsonb NOT NULL DEFAULT '[]',
    generation bigint NOT NULL DEFAULT 0,
    lease uuid,
    lease_until timestamptz,
    retry_at timestamptz
);
INSERT INTO github_topic_cache(singleton) VALUES (true);
CREATE TABLE github_public_updates (
    repository_id bigint PRIMARY KEY,
    repository text NOT NULL,
    summary jsonb NOT NULL,
    checked_at timestamptz NOT NULL DEFAULT now()
);
