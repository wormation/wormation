-- The public row keeps its original artifact and digest. Private snapshots
-- reuse the same member, entry, environment and backup machinery.
ALTER TABLE flow_package_releases
    ADD COLUMN deployment_of uuid,
    ADD COLUMN deployment_number integer,
    ADD COLUMN active_deployment uuid,
    ADD COLUMN deployment_bindings jsonb,
    ADD COLUMN author_id uuid,
    ADD FOREIGN KEY (tenant_id, deployment_of) REFERENCES flow_package_releases(tenant_id,id),
    ADD FOREIGN KEY (tenant_id, active_deployment) REFERENCES flow_package_releases(tenant_id,id),
    ADD CHECK (deployment_of IS NULL OR
        (active_deployment IS NULL AND deployment_number > 1 AND NOT is_test
         AND version = 'deployment/' || id::text));
CREATE UNIQUE INDEX package_deployment_history
    ON flow_package_releases(tenant_id, deployment_of, deployment_number)
    WHERE deployment_of IS NOT NULL;
ALTER TABLE flow_packages ADD COLUMN base_deployment uuid;
ALTER TABLE flows ADD COLUMN package_state_flow uuid;

-- Older workers resolve the public row directly. Fence those calls before
-- committing any children once a release has an active local update.
CREATE FUNCTION wormation_check_package_dispatch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('wormation.package_deployments', true) IS DISTINCT FROM '1'
       AND EXISTS (SELECT FROM flow_package_releases
                   WHERE tenant_id=NEW.tenant_id AND id=NEW.package_release_id
                     AND active_deployment IS NOT NULL) THEN
        RAISE EXCEPTION 'upgrade workers to support package deployments';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER package_dispatch_version BEFORE INSERT ON subflow_calls
    FOR EACH ROW WHEN (NEW.package_release_id IS NOT NULL)
    EXECUTE FUNCTION wormation_check_package_dispatch();
