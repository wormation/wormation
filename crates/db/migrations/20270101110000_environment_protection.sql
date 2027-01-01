-- Keep the previous admin-only policy on upgrade. A referenced name is
-- not a registration: a draft must never be able to grant write access.
LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE environments ADD COLUMN protected boolean NOT NULL DEFAULT true;
INSERT INTO environments (tenant_id, name) SELECT id, 'default' FROM tenants
ON CONFLICT DO NOTHING;
ALTER TABLE environments ALTER COLUMN protected SET DEFAULT false;

-- Run after tenants_provision_schema, once the new partition exists.
CREATE FUNCTION provision_default_environment() RETURNS trigger
LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
BEGIN
    INSERT INTO environments (tenant_id, name) VALUES (NEW.id, 'default');
    RETURN NEW;
END;
$$;
CREATE TRIGGER z_default_environment AFTER INSERT ON tenants
    FOR EACH ROW EXECUTE FUNCTION provision_default_environment();
