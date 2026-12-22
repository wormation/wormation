LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

CREATE TABLE agent_skill_folders (
    tenant_id uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    parent_id uuid,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 120),
    PRIMARY KEY (tenant_id, id),
    CONSTRAINT agent_skill_folder_sibling_name UNIQUE NULLS NOT DISTINCT (tenant_id, parent_id, name),
    FOREIGN KEY (tenant_id, parent_id) REFERENCES agent_skill_folders (tenant_id, id),
    CHECK (id IS DISTINCT FROM parent_id)
) PARTITION BY LIST (tenant_id);

-- Placement belongs to the draft. Published revisions stay immutable.
ALTER TABLE agent_skills
    ADD COLUMN folder_id uuid,
    ADD CONSTRAINT agent_skill_folder_on_draft CHECK (folder_id IS NULL OR revision = 0),
    ADD FOREIGN KEY (tenant_id, folder_id) REFERENCES agent_skill_folders (tenant_id, id);

CREATE INDEX agent_skills_folder ON agent_skills (tenant_id, folder_id)
    WHERE folder_id IS NOT NULL;

-- New tenants discover this parent via rustmation_create_tenant_schema.
DO $$
DECLARE
    app_schema name := current_schema();
    part record;
BEGIN
    FOR part IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE i.inhparent = format('%I.agent_skills', app_schema)::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.agent_skill_folders PARTITION OF %I.agent_skill_folders %s',
            part.tenant_schema, app_schema, part.bounds);
    END LOOP;
END
$$;

CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE ON agent_skill_folders
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();

CREATE FUNCTION agent_skill_folder_tree(p_tenant uuid)
RETURNS TABLE (id uuid, parent_id uuid, name text, path text[], ancestors uuid[])
LANGUAGE sql STABLE SET search_path FROM CURRENT AS $$
    WITH RECURSIVE tree AS (
        SELECT f.id, f.parent_id, f.name, ARRAY[f.name] AS path, ARRAY[f.id] AS ancestors
        FROM agent_skill_folders f WHERE f.tenant_id = p_tenant AND f.parent_id IS NULL
        UNION ALL
        SELECT f.id, f.parent_id, f.name, t.path || f.name, t.ancestors || f.id
        FROM tree t JOIN agent_skill_folders f ON f.tenant_id = p_tenant AND f.parent_id = t.id
    )
    SELECT * FROM tree
$$;
