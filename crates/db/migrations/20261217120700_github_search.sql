CREATE TABLE github_search_settings (
    tenant_id uuid PRIMARY KEY REFERENCES tenants(id) ON DELETE CASCADE,
    credential_id uuid,
    revision bigint NOT NULL,
    FOREIGN KEY (tenant_id,credential_id) REFERENCES credentials(tenant_id,id) DEFERRABLE INITIALLY DEFERRED
) PARTITION BY LIST(tenant_id);

CREATE TABLE github_search_budgets (
    tenant_id uuid NOT NULL,
    credential_id uuid NOT NULL,
    state jsonb NOT NULL DEFAULT '{}',
    PRIMARY KEY (tenant_id,credential_id),
    FOREIGN KEY (tenant_id,credential_id) REFERENCES credentials(tenant_id,id) ON DELETE CASCADE
) PARTITION BY LIST(tenant_id);

DO $$
DECLARE part record;
BEGIN
    FOR part IN
        SELECT n.nspname,pg_get_expr(c.relpartbound,c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE i.inhparent='flows'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.github_search_settings PARTITION OF %I.github_search_settings %s',
            part.nspname,current_schema(),part.bounds);
        EXECUTE format('CREATE TABLE %I.github_search_budgets PARTITION OF %I.github_search_budgets %s',
            part.nspname,current_schema(),part.bounds);
    END LOOP;
END $$;

CREATE TABLE github_anonymous_budget (
    singleton boolean PRIMARY KEY CHECK (singleton),
    state jsonb NOT NULL DEFAULT '{}'
);
INSERT INTO github_anonymous_budget(singleton) VALUES (true);
