-- Editing a bound credential in place must invalidate reviews just like
-- selecting another credential. Keep the existing budget for this ID.
CREATE FUNCTION invalidate_github_release_reviews() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE github_search_settings SET release_revision=release_revision+1
        WHERE tenant_id=NEW.tenant_id AND release_credential_id=NEW.id;
    IF FOUND THEN
        DELETE FROM plugin_fetches WHERE tenant_id=NEW.tenant_id AND release_revision IS NOT NULL;
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER invalidate_github_release_reviews AFTER UPDATE ON credentials
    FOR EACH ROW WHEN (NEW.type='githubApi' AND
        (OLD.sealed_fields, OLD.external_fields, OLD.managed_fields, OLD.public_meta) IS DISTINCT FROM
        (NEW.sealed_fields, NEW.external_fields, NEW.managed_fields, NEW.public_meta))
    EXECUTE FUNCTION invalidate_github_release_reviews();
