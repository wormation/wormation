-- Callback rules of the active linked build, by devlink node type.
ALTER TABLE plugin_dev_links ADD COLUMN callback_triggers jsonb
    CHECK (jsonb_typeof(callback_triggers) = 'object');
