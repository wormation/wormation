-- Only fresh installations receive a row, under the migrator's session lock.
CREATE TABLE pending_admin_setup (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton)
);

CREATE FUNCTION consume_admin_setup() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM pending_admin_setup;
    RETURN NEW;
END;
$$;

CREATE TRIGGER consume_admin_setup AFTER INSERT ON users
FOR EACH ROW EXECUTE FUNCTION consume_admin_setup();
